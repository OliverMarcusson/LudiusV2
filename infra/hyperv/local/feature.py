"""Change only range services, preserving AD, mail and the Windows connectivity probe."""
import re
import subprocess
import sys
from pathlib import Path


def run(*args):
    subprocess.run(args, check=True, stdout=subprocess.DEVNULL)


def configure(name, enabled):
    if name == "chat":
        run("systemctl", "enable" if enabled else "disable", "--now", "mattermost")
        return
    if name == "share":
        loc = Path("/etc/samba/smb.conf")
        check = ["testparm", "-s", "--suppress-prompt"]
        reload_cmd = ["smbcontrol", "all", "reload-config"]
        before = loc.read_text()
        after = before.replace("    # ludius-console\n    available = no\n", "")
        if not enabled:
            def block(match):
                return re.sub(r"(?m)^\[[^\n]+\]$", r"\g<0>\n    # ludius-console\n    available = no", match[0])
            after = re.sub(r"(?ms)^# BEGIN ludius (team|roster [a-z0-9-]+) shares$.*?^# END ludius \1 shares$", block, after)
    elif name == "intranet":
        loc = Path("/etc/nginx/sites-enabled/ludius.conf")
        check = ["nginx", "-t"]
        reload_cmd = ["systemctl", "reload", "nginx"]
        before = loc.read_text()
        line = "    if ($uri != /connecttest.txt) { return 503; } # ludius-console\n"
        after = before.replace(line, "")
        marker = "root /var/www/intranet;\n"
        if after.count(marker) != 1:
            raise ValueError("Intranet vhost missing")
        if not enabled:
            after = after.replace(marker, marker + line)
    else:
        raise ValueError("Unknown feature")
    if not enabled and "ludius-console" not in after:
        raise ValueError("No matching range configuration")
    if before != after:
        try:
            loc.write_text(after)
            run(*check)
            run(*reload_cmd)
        except Exception:
            loc.write_text(before)
            run(*reload_cmd)
            raise


if __name__ == "__main__":
    configure(sys.argv[1], sys.argv[2] == "enable")
