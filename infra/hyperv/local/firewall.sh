#!/bin/bash
# Keep the management NIC isolated from range services, even during package installation.
set -euo pipefail
host=${SSH_CONNECTION%% *}
[[ $host =~ ^[0-9.]+$ && $host == "$(ip route show default dev eth0 | awk 'NR==1 {print $3}')" ]]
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
