//! Local QEMU/KVM backend for ludius-host-agent (no Proxmox required).
//! Configured via AGENT_BACKEND=qemu and QEMU_MANIFEST=/path/to/vms.json.
use crate::error::{E, R, down};
use crate::guest::Guest;
use crate::proxmox::{abs, key_delay, path, steps, valid_name};
use crate::qmp::{self, Qmp};
use crate::rfb::Captures;
use base64::Engine;
use ludius_proto::v1::lifecycle_request::Op;
use ludius_proto::v1::{GuestExecResult, VmInfo};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Debug, Clone, Deserialize)]
pub struct VmEntry {
    pub id: u32,
    pub name: String,
    pub qmp: PathBuf,
    #[serde(default)]
    pub qga: Option<PathBuf>,
    #[serde(default)]
    pub vsock_cid: Option<u32>,
    #[serde(default)]
    pub server: bool,
}

pub struct LocalVm {
    pub entry: VmEntry,
    pub qmp: Qmp,
    pub guest: Guest,
    pub input: tokio::sync::Mutex<()>,
    pub pointer: Mutex<Option<(i32, i32)>>,
    pub screen: Mutex<Option<(i32, i32)>>,
}

pub struct LocalQemu {
    pub host: String,
    manifest: PathBuf,
    scratch_dir: PathBuf,
    vsock_port: u32,
    screen: (i32, i32),
    cache: Mutex<HashMap<String, Arc<LocalVm>>>,
    captures: Captures,
}

async fn pause(lo: u64, hi: u64) {
    tokio::time::sleep(Duration::from_millis(rand::random_range(lo..hi))).await;
}

impl LocalQemu {
    pub fn new(host: String, manifest: PathBuf, scratch_dir: PathBuf, vsock_port: u32, screen: (i32, i32)) -> Self {
        Self {
            host,
            manifest,
            scratch_dir,
            vsock_port,
            screen,
            cache: Mutex::default(),
            captures: Captures::default(),
        }
    }

    fn entries(&self) -> R<Vec<VmEntry>> {
        let text = std::fs::read_to_string(&self.manifest)
            .map_err(|e| E::Down(format!("manifest {}: {e}", self.manifest.display())))?;
        serde_json::from_str(&text).map_err(|e| E::Failed(format!("manifest parse: {e}")))
    }

    pub fn get(&self, name: &str) -> R<Arc<LocalVm>> {
        if !valid_name(name) {
            return Err(E::Arg("invalid VM name".into()));
        }
        let entries = self.entries()?;
        let entry = entries
            .into_iter()
            .find(|v| v.name == name)
            .ok_or_else(|| E::NotFound(format!("no local VM named {name}")))?;
        let mut cache = self.cache.lock().unwrap();
        if let Some(existing) = cache.get(name)
            && existing.entry.qmp == entry.qmp
            && existing.entry.vsock_cid == entry.vsock_cid
        {
            return Ok(existing.clone());
        }
        let vm = Arc::new(LocalVm {
            qmp: Qmp { path: entry.qmp.clone() },
            guest: Guest::new(&entry.name, entry.vsock_cid, self.vsock_port),
            entry,
            input: Default::default(),
            pointer: Mutex::new(None),
            screen: Mutex::new(None),
        });
        cache.insert(name.into(), vm.clone());
        Ok(vm)
    }

    async fn is_running(qmp: &Qmp) -> bool {
        matches!(
            qmp.execute("query-status", None).await,
            Ok(v) if v["running"].as_bool() == Some(true)
        )
    }

    pub async fn list_vms(&self) -> R<Vec<VmInfo>> {
        let entries = self.entries()?;
        let mut out = Vec::new();
        for e in entries.into_iter().filter(|e| !e.server) {
            let running = Self::is_running(&Qmp { path: e.qmp.clone() }).await;
            let (w, h) = if running { self.screen } else { (0, 0) };
            out.push(VmInfo {
                name: e.name,
                state: if running { "running" } else { "off" }.into(),
                width: w,
                height: h,
            });
        }
        out.sort_by_key(|v| v.name.to_lowercase());
        Ok(out)
    }

    pub async fn resources(&self) -> R<Value> {
        let entries = self.entries()?;
        let mut out = Vec::new();
        for e in entries {
            let running = Self::is_running(&Qmp { path: e.qmp.clone() }).await;
            out.push(json!({
                "vmid": e.id,
                "name": e.name,
                "status": if running { "running" } else { "stopped" },
                "type": "qemu",
                "node": self.host,
                "pool": "ludius",
            }));
        }
        Ok(Value::Array(out))
    }

    pub async fn frame(&self, name: &str, max_width: usize) -> R<Arc<Vec<u8>>> {
        let vm = self.get(name)?;
        if vm.entry.server {
            self.captures.close(name);
            return Err(E::Denied(format!("{name} is a range server: not on the monitor")));
        }
        let qmp_path = vm.qmp.path.clone();
        let connect = move || -> crate::rfb::Connect {
            Box::pin(async move { Qmp { path: qmp_path }.vnc_client().await })
        };
        self.captures
            .frame(name, format!("local|{}", vm.entry.id), connect, max_width)
            .await
    }

    fn screen_of(&self, vm: &LocalVm) -> (i32, i32) {
        vm.screen.lock().unwrap().unwrap_or(self.screen)
    }

    async fn send(vm: &LocalVm, events: Vec<Value>) -> R<()> {
        vm.qmp
            .execute("input-send-event", Some(json!({ "events": events })))
            .await
            .map(|_| ())
    }

    pub async fn move_to(&self, vm: &LocalVm, x: i32, y: i32, duration_ms: u32) -> R<()> {
        let (w, h) = self.screen_of(vm);
        if x < 0 || y < 0 || x >= w || y >= h {
            return Err(E::Arg(format!("({x}, {y}) is off the {w}x{h} screen")));
        }
        let from = *vm.pointer.lock().unwrap();
        let n = steps(from, duration_ms);
        let bend = (rand::random::<f64>() - 0.5) * 0.25;
        for (i, (px, py)) in path(from, x, y, n, bend).into_iter().enumerate() {
            Self::send(vm, vec![qmp::abs("x", abs(px, w)), qmp::abs("y", abs(py, h))]).await?;
            if (i as i32) + 1 < n {
                tokio::time::sleep(Duration::from_millis((duration_ms / n as u32) as u64)).await;
            }
        }
        *vm.pointer.lock().unwrap() = Some((x, y));
        Ok(())
    }

    pub async fn click(&self, vm: &LocalVm, button: i32, count: u32) -> R<()> {
        let name = match button {
            1 => "left",
            2 => "right",
            3 => "middle",
            _ => return Err(E::Arg("no such button".into())),
        };
        for i in 0..count.max(1) {
            Self::send(vm, vec![qmp::button(name, true)]).await?;
            pause(45, 95).await;
            Self::send(vm, vec![qmp::button(name, false)]).await?;
            if i + 1 < count {
                pause(70, 130).await;
            }
        }
        Ok(())
    }

    pub async fn key(&self, vm: &LocalVm, vk: u32, down: bool) -> R<()> {
        Self::send(vm, vec![qmp::key(&qmp::qcode(vk)?, down)]).await
    }

    pub async fn chord(&self, vm: &LocalVm, keys: &[u32]) -> R<()> {
        let codes = keys.iter().map(|&k| qmp::qcode(k)).collect::<R<Vec<_>>>()?;
        for k in &codes {
            Self::send(vm, vec![qmp::key(k, true)]).await?;
            pause(20, 50).await;
        }
        for k in codes.iter().rev() {
            Self::send(vm, vec![qmp::key(k, false)]).await?;
            pause(15, 35).await;
        }
        Ok(())
    }

    pub async fn type_text(&self, vm: &LocalVm, text: &str, mean_ms: u32, jitter_ms: u32) -> R<()> {
        let keys = text.chars().map(qmp::for_char).collect::<R<Vec<_>>>()?;
        for (q, shift) in keys {
            if shift {
                Self::send(vm, vec![qmp::key("shift", true)]).await?;
            }
            Self::send(vm, vec![qmp::key(&q, true)]).await?;
            pause(25, 60).await;
            Self::send(vm, vec![qmp::key(&q, false)]).await?;
            if shift {
                Self::send(vm, vec![qmp::key("shift", false)]).await?;
            }
            let d = key_delay(mean_ms, jitter_ms);
            if d > 0 {
                tokio::time::sleep(Duration::from_millis(d)).await;
            }
        }
        Ok(())
    }

    pub async fn ctrl_alt_del(&self, vm: &LocalVm) -> R<()> {
        let keys: Vec<Value> = ["ctrl", "alt", "delete"]
            .iter()
            .map(|k| json!({ "type": "qcode", "data": k }))
            .collect();
        vm.qmp
            .execute("send-key", Some(json!({ "keys": keys })))
            .await
            .map(|_| ())
    }

    pub async fn scroll(&self, vm: &LocalVm, notches: i32) -> R<()> {
        let wheel = if notches > 0 { "wheel-up" } else { "wheel-down" };
        for _ in 0..notches.unsigned_abs() {
            Self::send(vm, vec![qmp::button(wheel, true), qmp::button(wheel, false)]).await?;
            pause(40, 110).await;
        }
        Ok(())
    }

    pub async fn screenshot(&self, vm: &LocalVm) -> R<(Vec<u8>, i32, i32)> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.scratch_dir)
            .map_err(down)?;
        let file = self.scratch_dir.join(format!("{:032x}.png", rand::random::<u128>()));
        let res = async {
            vm.qmp
                .execute("screendump", Some(json!({ "filename": file, "format": "png" })))
                .await?;
            let png = tokio::fs::read(&file).await.map_err(down)?;
            if png.len() < 24 {
                return Err(down("screendump: short PNG"));
            }
            let be = |o: usize| i32::from_be_bytes(png[o..o + 4].try_into().unwrap());
            let (w, h) = (be(16), be(20));
            Ok((png, w, h))
        }
        .await;
        let _ = std::fs::remove_file(&file);
        res
    }

    pub async fn guest_exec(&self, name: &str, command: &[String], timeout: Duration) -> R<GuestExecResult> {
        if command.is_empty() {
            return Err(E::Arg("no command".into()));
        }
        let vm = self.get(name)?;
        let qga = vm
            .entry
            .qga
            .as_ref()
            .ok_or_else(|| E::Down(format!("{name} has no qemu-ga socket configured")))?;
        let pid = qga_call(
            qga,
            "guest-exec",
            json!({
                "path": command[0],
                "arg": &command[1..],
                "capture-output": true,
            }),
        )
        .await?["pid"]
            .as_i64()
            .ok_or_else(|| down("guest-exec: no pid"))?;

        let deadline = Instant::now() + timeout;
        loop {
            let st = qga_call(qga, "guest-exec-status", json!({ "pid": pid })).await?;
            if st["exited"].as_bool() == Some(true) {
                let dec = |k: &str| -> String {
                    st[k]
                        .as_str()
                        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_default()
                };
                return Ok(GuestExecResult {
                    exited: true,
                    exitcode: st["exitcode"].as_i64().unwrap_or(-1) as i32,
                    out_data: dec("out-data"),
                    err_data: dec("err-data"),
                });
            }
            if Instant::now() >= deadline {
                return Ok(GuestExecResult {
                    exited: false,
                    exitcode: -1,
                    ..Default::default()
                });
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    pub async fn lifecycle(&self, name: &str, op: Op) -> R<String> {
        let vm = self.get(name)?;
        match op {
            Op::State => Ok(if Self::is_running(&vm.qmp).await { "Running" } else { "Off" }.into()),
            Op::Stop => {
                let _ = vm.qmp.execute("system_powerdown", None).await;
                Ok("Off".into())
            }
            Op::Start => {
                if Self::is_running(&vm.qmp).await {
                    Ok("Running".into())
                } else {
                    Err(E::Down(format!("{name} is not running (start local QEMU externally)")))
                }
            }
            _ => Err(E::Failed(format!("lifecycle op {op:?} is not supported on local QEMU backend"))),
        }
    }
}

async fn qga_call(sock: &PathBuf, cmd: &str, args: Value) -> R<Value> {
    let stream = tokio::time::timeout(Duration::from_secs(5), UnixStream::connect(sock))
        .await
        .map_err(|_| E::Down(format!("qga {} connect timed out", sock.display())))?
        .map_err(|e| E::Down(format!("qga {}: {e}", sock.display())))?;
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    // Sync the qemu-ga stream first so stale bytes from prior calls are flushed.
    let sync_id = rand::random::<u32>() as i64;
    let sync_req = format!("{}\n", json!({ "execute": "guest-sync-delimited", "arguments": { "id": sync_id } }));
    w.write_all(&[0xff]).await.map_err(down)?;
    w.write_all(sync_req.as_bytes()).await.map_err(down)?;
    let mut line = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line).await.map_err(down)?;
            if n == 0 {
                return Err(down("qga EOF during sync"));
            }
            let slice = line.strip_prefix(&[0xff]).unwrap_or(&line);
            if let Ok(v) = serde_json::from_slice::<Value>(slice)
                && v["return"].as_i64() == Some(sync_id)
            {
                return Ok(());
            }
        }
    })
    .await
    .map_err(|_| down("qga sync timed out"))??;

    let req = format!("{}\n", json!({ "execute": cmd, "arguments": args }));
    w.write_all(req.as_bytes()).await.map_err(down)?;
    line.clear();
    tokio::time::timeout(Duration::from_secs(15), reader.read_until(b'\n', &mut line))
        .await
        .map_err(|_| down("qga reply timed out"))?
        .map_err(down)?;
    let resp: Value = serde_json::from_slice(&line).map_err(down)?;
    if let Some(err) = resp.get("error") {
        return Err(E::Failed(format!("qga {}: {}", err["class"], err["desc"])));
    }
    Ok(resp["return"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn manifest_lists_non_server_vms_and_denies_server_frame() {
        let dir = std::env::temp_dir().join(format!("ludius-local-qemu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("vms.json");
        std::fs::write(
            &manifest,
            json!([
                {"id": 110, "name": "ludius-srv01", "qmp": dir.join("110.qmp"), "server": true},
                {"id": 122, "name": "ludius-lnord", "qmp": dir.join("122.qmp"), "vsock_cid": 122},
                {"id": 121, "name": "ludius-aberg", "qmp": dir.join("121.qmp"), "vsock_cid": 121}
            ])
            .to_string(),
        )
        .unwrap();

        let lq = LocalQemu::new("test-host".into(), manifest, dir.join("scratch"), 4555, (1920, 1080));
        let vms = lq.list_vms().await.unwrap();
        assert_eq!(vms.len(), 2);
        assert_eq!(vms[0].name, "ludius-aberg");
        assert_eq!(vms[0].state, "off");
        assert_eq!(vms[1].name, "ludius-lnord");

        let res = lq.resources().await.unwrap();
        assert_eq!(res.as_array().unwrap().len(), 3);

        let err = lq.frame("ludius-srv01", 640).await.unwrap_err();
        assert!(err.to_string().contains("range server"));
        assert!(lq.get("missing-vm").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
