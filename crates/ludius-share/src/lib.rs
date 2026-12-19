//! Share add-on: files on the range's SMB shares, read with smbclient (outcome checks only).
//! Not every range has shares; without this crate share checks read as unknown and file.share templates fail plan load.
use std::process::Command;

fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_default()
}

fn name_ok(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=121).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || b" ._()-".contains(c))
}

/// `\\host\share\name`; empty when LUDIUS_SHARE_HOST is unset.
pub fn unc(share: &str, name: &str) -> String {
    let host = env("LUDIUS_SHARE_HOST");
    if host.is_empty() {
        return String::new();
    }
    let tail = if name.is_empty() { String::new() } else { format!("\\{name}") };
    format!("\\\\{host}\\{share}{tail}")
}

/// A file's bytes: Some(Some(data)), Some(None) when it is not there, None when unreadable (unknown).
pub fn read(share: &str, name: &str, max_bytes: usize) -> Option<Option<Vec<u8>>> {
    let (host, addr, user, secret) = (env("LUDIUS_SHARE_HOST"), env("LUDIUS_SRV_HOST"), env("LUDIUS_EWS_USER"), env("LUDIUS_EWS_PASSWORD_FILE"));
    if host.is_empty() || addr.is_empty() || user.is_empty() || secret.is_empty() || !name_ok(share) || !name_ok(name) {
        return None;
    }
    if env("LUDIUS_SHARE_SSH") == "1" {
        return read_local(share, name, max_bytes, &secret);
    }
    let password = std::fs::read_to_string(&secret).ok()?.trim().to_string();
    let tmp = std::env::temp_dir().join(format!("ludius-share-{}-{}", std::process::id(), rand::random::<u64>()));
    let mut cmd = Command::new("timeout");
    cmd.args(["-k", "5", "60", "smbclient", &format!("//{host}/{share}"), "-I", &addr]);
    let port = env("LUDIUS_SHARE_PORT");
    if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
        cmd.args(["-p", &port]);
    }
    let out = cmd
        .args(["-U", &user, "-m", "SMB3", "-c"])
        .arg(format!("get \"{name}\" {}", tmp.display()))
        .env("PASSWD", password)
        .output()
        .ok()?;
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let data = std::fs::read(&tmp).ok();
    let _ = std::fs::remove_file(&tmp);
    if said.contains("NT_STATUS_OBJECT_NAME_NOT_FOUND") && !said.contains("NT_STATUS_LOGON") {
        return Some(None);
    }
    let data = data?;
    if !out.status.success() || data.len() > max_bytes {
        return None;
    }
    Some(Some(data))
}

// The private Hyper-V switch has no host adapter. Run smbclient on the range server,
// using the same pinned SSH endpoint as chat. Only validated single components reach the shell.
fn read_local(share: &str, name: &str, max_bytes: usize, secret: &str) -> Option<Option<Vec<u8>>> {
    use std::io::Write;
    use std::process::Stdio;

    let host = env("LUDIUS_CHAT_HOST").parse::<std::net::Ipv4Addr>().ok()?;
    let known = format!("UserKnownHostsFile={}", env("LUDIUS_CHAT_KNOWN_HOSTS"));
    let password = std::fs::read_to_string(secret).ok()?;
    let mut child = Command::new("ssh")
        .args(["-T", "-i", &env("LUDIUS_CHAT_KEY"), "-o", &known, "-o", "StrictHostKeyChecking=yes"])
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(format!("ludius@{host}"))
        .arg(format!("timeout -k 5 60 python3 lab/infra/hyperv/local/share-read.py '{share}' '{name}' {max_bytes}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn().ok()?;
    child.stdin.take()?.write_all(password.trim().as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    match out.status.code()? {
        0 if out.stdout.len() <= max_bytes => Some(Some(out.stdout)),
        44 if out.stdout.is_empty() => Some(None),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires a provisioned local range with the share test fixture"]
    fn local_reader() {
        assert_eq!(super::read("Finance", "local reader probe.txt", 64), Some(Some(b"range check".to_vec())));
        assert_eq!(super::read("Finance", "local reader probe.txt", 1), None);
        assert_eq!(super::read("Finance", "absent probe.txt", 64), Some(None));
        assert_eq!(super::read("MissingShare", "absent probe.txt", 64), None);
    }

    #[test]
    fn names() {
        unsafe { std::env::set_var("LUDIUS_SHARE_HOST", "srv01") };
        assert_eq!(super::unc("Finance", "a.txt"), r"\\srv01\Finance\a.txt");
        assert!(super::name_ok("Finance (Q3).xlsx"));
        assert!(!super::name_ok("../x"));
        assert!(!super::name_ok("a\"b"));
    }
}
