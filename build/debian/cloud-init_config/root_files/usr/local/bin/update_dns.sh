#!/bin/sh
# Copyright 2026 The Android Open Source Project
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#      http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.

set -e

IFACE="$1"
shift

if [ "$#" -eq 0 ]; then
    resolvectl revert "$IFACE"
    rm -f /etc/netplan/99-android-dns.yaml
    netplan apply
    exit 0
fi

DNS_LIST=""
NETPLAN_ADDRS=""
for dns in "$@"; do
    DNS_LIST="$DNS_LIST $dns"
    if [ -z "$NETPLAN_ADDRS" ]; then
        NETPLAN_ADDRS="\"$dns\""
    else
        NETPLAN_ADDRS="$NETPLAN_ADDRS, \"$dns\""
    fi
done

resolvectl dns "$IFACE" $DNS_LIST

cat << EOF > /etc/netplan/99-android-dns.yaml
network:
  version: 2
  ethernets:
    $IFACE:
      nameservers:
        addresses: [$NETPLAN_ADDRS]
EOF

netplan apply
