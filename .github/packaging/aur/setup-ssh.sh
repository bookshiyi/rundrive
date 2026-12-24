#!/usr/bin/env bash
set -euo pipefail

# 根据 AUR_SSH_PRIVATE_KEY 与 AUR_KNOWN_HOSTS 配置只供 AUR 使用的 SSH key 与
# host 配置。主机密钥必须由调用方固定提供；缺失时直接失败（不调用 ssh-keyscan）。
: "${AUR_SSH_PRIVATE_KEY:?AUR_SSH_PRIVATE_KEY is required}"
: "${AUR_KNOWN_HOSTS:?AUR_KNOWN_HOSTS is required; pin the AUR SSH host key instead of trusting ssh-keyscan}"

ssh_dir="${HOME:?HOME is required}/.ssh"
install -d -m 700 "$ssh_dir"
printf '%s\n' "$AUR_SSH_PRIVATE_KEY" | tr -d '\r' > "$ssh_dir/aur_key"
chmod 600 "$ssh_dir/aur_key"

printf '%s\n' "$AUR_KNOWN_HOSTS" | tr -d '\r' > "$ssh_dir/known_hosts"
chmod 644 "$ssh_dir/known_hosts"

cat > "$ssh_dir/config" <<'EOF'
Host aur.archlinux.org
  IdentityFile ~/.ssh/aur_key
  IdentitiesOnly yes
  StrictHostKeyChecking yes
  User aur
EOF
chmod 600 "$ssh_dir/config"
