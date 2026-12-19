#!/bin/bash
# Runs on the guest (as root) from a roster kit roster.ps1 unpacked under lab/rosters/<id>: roster.yml locally.
# Uses the Ansible the base provisioning installed (no downloads: the firewall stays sealed). Extra arguments go to
# ansible-playbook (secrets_file is required).
set -euo pipefail
root=$(cd "$(dirname "$0")/../../.." && pwd)
cd "$root"
find infra roster.json -type f \( -name '*.yml' -o -name '*.j2' -o -name '*.py' -o -name '*.sh' -o -name '*.json' \) \
  -exec sed -i 's/\r$//' {} +
command -v ansible-playbook >/dev/null || { echo 'ansible-playbook missing: provision the base lab first' >&2; exit 1; }
export ANSIBLE_ROLES_PATH="$root/infra/ansible/roles" ANSIBLE_LOCALHOST_WARNING=False ANSIBLE_INVENTORY_UNPARSED_WARNING=False \
  ANSIBLE_NOCOLOR=1 ANSIBLE_FORCE_COLOR=0 ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3
exec ansible-playbook -i localhost, infra/hyperv/local/roster.yml -e repo_root="$root" "$@"
