#!/bin/bash
# Runs on the guest (as root) from the unpacked bundle provision.ps1 copied: Ansible locally, against this machine.
# Extra arguments go to ansible-playbook (e.g. --tags, -v).
set -euo pipefail
root=$(cd "$(dirname "$0")/../../.." && pwd)
cd "$root"
# A Windows checkout may carry CRLF; intranet downloads stay byte for byte.
find infra data/chat.yaml runs build -type f \( -name '*.yml' -o -name '*.yaml' -o -name '*.j2' -o -name '*.py' -o -name '*.sh' \) \
  -exec sed -i 's/\r$//' {} +
export DEBIAN_FRONTEND=noninteractive
if ! command -v ansible-playbook >/dev/null; then
  apt-get -qq update
  apt-get -qq install -y --no-install-recommends ansible-core python3-apt >/dev/null
fi
export ANSIBLE_ROLES_PATH="$root/infra/ansible/roles" ANSIBLE_LOCALHOST_WARNING=False ANSIBLE_INVENTORY_UNPARSED_WARNING=False \
  ANSIBLE_NOCOLOR=1 ANSIBLE_FORCE_COLOR=0 ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3
exec ansible-playbook -i localhost, infra/hyperv/local/guest.yml -e repo_root="$root" "$@"
