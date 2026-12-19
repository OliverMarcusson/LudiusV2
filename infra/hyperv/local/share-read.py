"""Read one SMB file over the local lab SSH connection. Exit 44 means proven absent."""
import os
import re
import subprocess
import sys
import tempfile

share, name, limit = sys.argv[1:]
if not all(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9 ._()-]{0,120}", s) for s in (share, name)):
    sys.exit(1)
os.environ["PASSWD"] = sys.stdin.read().strip()
with tempfile.TemporaryDirectory() as directory:
    result = subprocess.run(
        ["smbclient", f"//srv01/{share}", "-I", "10.77.0.11", "-U", "ludiussvc@corp.ludius.test",
         "-m", "SMB3", "-c", f'get "{name}" payload'],
        cwd=directory, capture_output=True, timeout=50,
    )
    if result.returncode:
        sys.exit(44 if result.stdout.startswith(b"NT_STATUS_OBJECT_NAME_NOT_FOUND opening remote file ") else 1)
    with open(os.path.join(directory, "payload"), "rb") as file:
        data = file.read(int(limit) + 1)
    if len(data) > int(limit):
        sys.exit(1)
    sys.stdout.buffer.write(data)
