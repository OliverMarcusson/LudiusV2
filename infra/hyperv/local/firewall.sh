#!/bin/bash
# Keep the management NIC isolated from range services, even during package installation.
set -euo pipefail
gateway=$(ip -4 route show default dev eth0 | awk 'NR==1 {print $3}')
[[ $gateway =~ ^(10\.|172\.(1[6-9]|2[0-9]|3[01])\.|192\.168\.)[0-9.]+$ ]]
if [[ ${1:-} == refresh ]]; then
    # Default Switch subnets can change when Windows restarts. Only ever
    # rebind the sealed management rule, never reopen package access at boot.
    host=$gateway
    set -- sealed
else
    host=${SSH_CONNECTION%% *}
    [[ $host == "$gateway" ]]
fi
case ${1:-} in
  build) allow="oifname eth0 udp dport 53 accept
    oifname eth0 tcp dport {53,80,443} accept" ;;
  sealed) allow="" ;;
  *) exit 2 ;;
esac
export DEBIAN_FRONTEND=noninteractive
command -v nft >/dev/null || apt-get -y install nftables
cat >/etc/nftables.conf.new <<EOF
table inet ludius
delete table inet ludius
table inet ludius {
  chain output {
    type filter hook output priority 0; policy accept;
    oifname != "lo" tcp dport {25,465,587,2525} drop
  }
}
table inet local_range
delete table inet local_range
table inet local_range {
  chain input {
    type filter hook input priority -10; policy accept;
    iifname eth0 ip saddr $host tcp dport 22 accept
    iifname eth0 udp sport 67 udp dport 68 accept
    iifname eth0 ct state established,related accept
    iifname eth0 drop
  }
  chain forward {
    type filter hook forward priority -10; policy drop;
  }
  chain output {
    type filter hook output priority -10; policy accept;
    oifname eth0 ip daddr $host tcp sport 22 ct state established accept
    oifname eth0 udp sport 68 udp dport 67 accept
    $allow
    oifname eth0 reject
  }
}
EOF
nft -f /etc/nftables.conf.new
mv /etc/nftables.conf.new /etc/nftables.conf
systemctl enable nftables
if [[ $1 == sealed && $0 != /usr/local/sbin/ludius-firewall ]]; then
    install -m 0755 "$0" /usr/local/sbin/ludius-firewall
    cat >/etc/systemd/system/ludius-management.service <<'UNIT'
[Unit]
Description=Bind sealed Hyper-V SSH rules to the current Default Switch gateway
Wants=network-online.target
After=network-online.target nftables.service
[Service]
Type=oneshot
ExecStart=/bin/bash /usr/local/sbin/ludius-firewall refresh
Restart=on-failure
RestartSec=10
[Install]
WantedBy=multi-user.target
UNIT
    systemctl daemon-reload
    systemctl enable ludius-management.service
fi
