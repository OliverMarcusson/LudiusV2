mod error;
mod guest;
mod local;
mod proxmox;
mod pve;
mod qmp;
mod rfb;

use error::{E, R};
use local::LocalQemu;
use ludius_proto::v1::host_agent_server::{HostAgent, HostAgentServer};
use ludius_proto::v1::*;
use proxmox::{Options, Proxmox};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tonic::{Request, Response, Status};

type Res<T> = Result<Response<T>, Status>;

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

enum Backend {
    Proxmox(Arc<Proxmox>),
    Local(Arc<LocalQemu>),
}

struct Agent {
    backend: Backend,
}

#[tonic::async_trait]
impl HostAgent for Agent {
    async fn input(&self, r: Request<InputRequest>) -> Res<InputResult> {
        use input_request::Action;
        let r = r.into_inner();
        let action = r.action.ok_or(E::Arg("no action".into()))?;
        match &self.backend {
            Backend::Proxmox(pm) => {
                let vm = pm.get(&r.vm).await?;
                let _gate = vm.input.lock().await;
                match action {
                    Action::Move(m) => pm.move_to(&vm, m.x, m.y, m.duration_ms).await,
                    Action::Click(c) => pm.click(&vm, c.button + 1, c.count).await,
                    Action::Key(k) => pm.key(&vm, k.vk, k.down).await,
                    Action::Chord(c) => pm.chord(&vm, &c.vk).await,
                    Action::Type(t) => pm.type_text(&vm, &t.text, t.mean_ms, t.jitter_ms).await,
                    Action::CtrlAltDel(_) => pm.ctrl_alt_del(&vm).await,
                    Action::Scroll(s) => pm.scroll(&vm, s.notches).await,
                }?;
            }
            Backend::Local(lq) => {
                let vm = lq.get(&r.vm)?;
                let _gate = vm.input.lock().await;
                match action {
                    Action::Move(m) => lq.move_to(&vm, m.x, m.y, m.duration_ms).await,
                    Action::Click(c) => lq.click(&vm, c.button + 1, c.count).await,
                    Action::Key(k) => lq.key(&vm, k.vk, k.down).await,
                    Action::Chord(c) => lq.chord(&vm, &c.vk).await,
                    Action::Type(t) => lq.type_text(&vm, &t.text, t.mean_ms, t.jitter_ms).await,
                    Action::CtrlAltDel(_) => lq.ctrl_alt_del(&vm).await,
                    Action::Scroll(s) => lq.scroll(&vm, s.notches).await,
                }?;
            }
        }
        Ok(Response::new(InputResult { host_time_ms: now_ms() }))
    }

    async fn observe(&self, r: Request<ObserveRequest>) -> Res<ObserveResult> {
        let r = r.into_inner();
        let req = r.request.unwrap_or(SnapshotRequest { wait_settle: true, ..Default::default() });
        let timeout = Duration::from_millis((if req.timeout_ms == 0 { 5000 } else { req.timeout_ms }) as u64 + 10_000);
        let ask = ObserverRequest { id: 0, body: Some(observer_request::Body::Snapshot(req)) };
        let (res, hello, screen_slot) = match &self.backend {
            Backend::Proxmox(pm) => {
                let vm = pm.get(&r.vm).await?;
                let (res, hello) = vm.guest.request(ask, timeout).await?;
                (res, hello, Some(vm.screen.lock().unwrap().is_some()))
            }
            Backend::Local(lq) => {
                let vm = lq.get(&r.vm)?;
                let (res, hello) = vm.guest.request(ask, timeout).await?;
                (res, hello, Some(vm.screen.lock().unwrap().is_some()))
            }
        };
        let _ = screen_slot;
        let snapshot = match res.body {
            Some(observer_response::Body::Snapshot(s)) => s,
            Some(observer_response::Body::Error(e)) => return Err(E::Failed(format!("observer: {e}")).into()),
            _ => return Err(E::Failed("observer: no snapshot in the answer".into()).into()),
        };
        if snapshot.screen_width > 0 && snapshot.screen_height > 0 {
            match &self.backend {
                Backend::Proxmox(pm) => {
                    if let Ok(vm) = pm.get(&r.vm).await {
                        *vm.screen.lock().unwrap() = Some((snapshot.screen_width, snapshot.screen_height));
                    }
                }
                Backend::Local(lq) => {
                    if let Ok(vm) = lq.get(&r.vm) {
                        *vm.screen.lock().unwrap() = Some((snapshot.screen_width, snapshot.screen_height));
                    }
                }
            }
        }
        Ok(Response::new(ObserveResult { snapshot: Some(snapshot), hello, host_time_ms: now_ms() }))
    }

    async fn lifecycle(&self, r: Request<LifecycleRequest>) -> Res<LifecycleResult> {
        let r = r.into_inner();
        let op = lifecycle_request::Op::try_from(r.op).map_err(|_| E::Arg("no such op".into()))?;
        let state = match &self.backend {
            Backend::Proxmox(pm) => pm.lifecycle(&r.vm, op, &r.checkpoint, &r.target).await?,
            Backend::Local(lq) => lq.lifecycle(&r.vm, op).await?,
        };
        Ok(Response::new(LifecycleResult { state }))
    }

    async fn screenshot(&self, r: Request<ScreenshotRequest>) -> Res<ScreenshotResult> {
        let vm_name = r.into_inner().vm;
        let (png, width, height) = match &self.backend {
            Backend::Proxmox(pm) => {
                let vm = pm.get(&vm_name).await?;
                pm.screenshot(&vm).await?
            }
            Backend::Local(lq) => {
                let vm = lq.get(&vm_name)?;
                lq.screenshot(&vm).await?
            }
        };
        Ok(Response::new(ScreenshotResult { png, width, height }))
    }

    async fn read_guest_file(&self, r: Request<GuestFileRequest>) -> Res<FileContent> {
        let r = r.into_inner();
        let file = r.file.ok_or(E::Arg("no file".into()))?;
        let ask = ObserverRequest { id: 0, body: Some(observer_request::Body::ReadFile(file)) };
        let (res, _) = match &self.backend {
            Backend::Proxmox(pm) => pm.get(&r.vm).await?.guest.request(ask, Duration::from_secs(30)).await?,
            Backend::Local(lq) => lq.get(&r.vm)?.guest.request(ask, Duration::from_secs(30)).await?,
        };
        match res.body {
            Some(observer_response::Body::File(f)) => Ok(Response::new(f)),
            Some(observer_response::Body::Error(e)) if e == "unknown request" => Err(Status::unimplemented("observer has no read_file")),
            Some(observer_response::Body::Error(e)) => Err(E::Failed(format!("observer: {e}")).into()),
            _ => Err(E::Failed("observer: no file in the answer".into()).into()),
        }
    }

    async fn info(&self, _: Request<InfoRequest>) -> Res<AgentInfo> {
        let (backend, host) = match &self.backend {
            Backend::Proxmox(pm) => ("proxmox".into(), pm.o.node.clone()),
            Backend::Local(lq) => ("qemu".into(), lq.host.clone()),
        };
        Ok(Response::new(AgentInfo { backend, host }))
    }

    async fn guest_exec(&self, r: Request<GuestExecRequest>) -> Res<GuestExecResult> {
        let r = r.into_inner();
        let timeout = Duration::from_secs(if r.timeout_s == 0 { 60 } else { r.timeout_s.min(600) } as u64);
        let res = match &self.backend {
            Backend::Proxmox(pm) => pm.guest_exec(&r.vm, &r.command, timeout).await?,
            Backend::Local(lq) => lq.guest_exec(&r.vm, &r.command, timeout).await?,
        };
        Ok(Response::new(res))
    }

    async fn resources(&self, _: Request<ResourcesRequest>) -> Res<ResourcesResult> {
        let (node, json) = match &self.backend {
            Backend::Proxmox(pm) => (pm.o.node.clone(), pm.resources().await?.to_string()),
            Backend::Local(lq) => (lq.host.clone(), lq.resources().await?.to_string()),
        };
        Ok(Response::new(ResourcesResult { node, json }))
    }

    async fn list_vms(&self, _: Request<ListVmsRequest>) -> Res<ListVmsResult> {
        let vms = match &self.backend {
            Backend::Proxmox(pm) => pm.list_vms().await?,
            Backend::Local(lq) => lq.list_vms().await?,
        };
        Ok(Response::new(ListVmsResult { vms }))
    }

    async fn frame(&self, r: Request<FrameRequest>) -> Res<FrameResult> {
        let r = r.into_inner();
        let width = if r.max_width <= 0 { 640 } else { r.max_width.min(8192) } as usize;
        let jpeg = match &self.backend {
            Backend::Proxmox(pm) => pm.frame(&r.vm, width).await?,
            Backend::Local(lq) => lq.frame(&r.vm, width).await?,
        };
        Ok(Response::new(FrameResult { jpeg: jpeg.to_vec() }))
    }
}

fn env(k: &str, default: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| default.into())
}

fn secret(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn parse_exempt(s: &str) -> R<HashSet<(u32, String)>> {
    s.split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|e| match e.split_once(':') {
            Some((id, name)) if name.starts_with("ludius-") && id.parse::<u32>().is_ok() => Ok((id.parse().unwrap(), name.to_string())),
            _ => Err(E::Arg(format!("PVE_CAP_EXEMPT entry {e} is not <vmid>:ludius-<name>"))),
        })
        .collect()
}

fn options() -> R<Options> {
    let max_running: usize = env("AGENT_MAX_RUNNING", "1").parse().map_err(|_| E::Arg("AGENT_MAX_RUNNING: not a number".into()))?;
    if max_running < 1 {
        return Err(E::Arg("AGENT_MAX_RUNNING must be at least 1".into()));
    }
    let res = env("PVE_RESOLUTION", "1920x1080");
    let screen = res
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .ok_or_else(|| E::Arg(format!("PVE_RESOLUTION {res} is not WxH")))?;
    Ok(Options {
        node: std::env::var("PVE_NODE").map_err(|_| E::Arg("PVE_NODE is not set".into()))?,
        pool: env("PVE_POOL", ""),
        run_dir: env("PVE_RUN_DIR", "/var/run/qemu-server").into(),
        scratch_dir: env("AGENT_SCRATCH_DIR", "/run/ludius-agent").into(),
        vsock_port: env("AGENT_VSOCK_PORT", "4555").parse().map_err(|_| E::Arg("AGENT_VSOCK_PORT: not a number".into()))?,
        screen,
        poll: Duration::from_secs(1),
        recheck: Duration::from_secs(5),
        max_running,
        cap_exempt: parse_exempt(&env("PVE_CAP_EXEMPT", ""))?,
        reservation_ttl: Duration::from_secs(300),
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr = env("AGENT_LISTEN", "127.0.0.1:7451").parse()?;
    let backend = match env("AGENT_BACKEND", "proxmox").as_str() {
        "qemu" | "local" => {
            let manifest: std::path::PathBuf = std::env::var("QEMU_MANIFEST")
                .map_err(|_| "AGENT_BACKEND=qemu requires QEMU_MANIFEST")?
                .into();
            let res = env("PVE_RESOLUTION", "1920x1080");
            let screen = res
                .split_once('x')
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .ok_or_else(|| format!("PVE_RESOLUTION {res} is not WxH"))?;
            let vsock_port: u32 = env("AGENT_VSOCK_PORT", "4555").parse()?;
            let scratch_dir: std::path::PathBuf = env("AGENT_SCRATCH_DIR", "/tmp/ludius-agent").into();
            let host = env("QEMU_HOST", "localhost");
            eprintln!("ludius-host-agent: local qemu manifest {} on {addr}", manifest.display());
            Backend::Local(Arc::new(LocalQemu::new(host, manifest, scratch_dir, vsock_port, screen)))
        }
        "proxmox" => {
            let o = options().map_err(|e| e.to_string())?;
            let token = secret(&env("PVE_TOKEN_FILE", "/run/secrets/pve_token")).ok_or("no PVE API token (PVE_TOKEN_FILE)")?;
            let ca = std::fs::read(env("PVE_CA", "/etc/pve/pve-root-ca.pem")).ok();
            let root = secret(&env("PVE_ROOT_PASSWORD_FILE", "/run/secrets/pve_root_password"));
            let api = pve::Pve::new(&env("PVE_URL", "https://127.0.0.1:8006"), token, ca.as_deref(), root).map_err(|e| e.to_string())?;
            eprintln!("ludius-host-agent: proxmox node {} pool {} on {addr}", o.node, o.pool);
            Backend::Proxmox(Arc::new(Proxmox::new(api, o)))
        }
        other => return Err(format!("unknown AGENT_BACKEND {other:?}; expected proxmox or qemu").into()),
    };
    let agent = Agent { backend };
    tonic::transport::Server::builder()
        .add_service(HostAgentServer::new(agent))
        .serve_with_shutdown(addr, async {
            // PID 1 in a container gets no default SIGTERM action.
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
            tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exempt() {
        let e = parse_exempt("110:ludius-srv01, 111:ludius-ex01,").unwrap();
        assert!(e.contains(&(110, "ludius-srv01".into())) && e.len() == 2);
        assert!(parse_exempt("110:srv01").is_err());
        assert!(parse_exempt("x:ludius-a").is_err());
    }
}
