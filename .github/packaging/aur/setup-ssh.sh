#!/usr/bin/env bash
set -euo pipefail

# 根据 AUR_SSH_PRIVATE_KEY 配置只供 AUR 使用的 SSH key 与 host 配置。
# AUR_HOST_KEYS 可在测试中替换；默认使用 ssh-keyscan 获取主机密钥。
: "${AUR_SSH_PRIVATE_KEY:?AUR_SSH_PRIVATE_KEY is required}"

ssh_dir="${HOME:?HOME is required}/.ssh"
install -d -m 700 "$ssh_dir"
printf '%s\n' "$AUR_SSH_PRIVATE_KEY" | tr -d '\r' > "$ssh_dir/aur_key"
chmod 600 "$ssh_dir/aur_key"

if [ -n "${AUR_KNOWN_HOSTS:-}" ]; then
    printf '%s\n' "$AUR_KNOWN_HOSTS" > "$ssh_dir/known_hosts"
else
    ssh-keyscan -t ed25519,rsa aur.archlinux.org > "$ssh_dir/known_hosts"
fi
chmod 644 "$ssh_dir/known_hosts"

cat > "$ssh_dir/config" <<'EOF'
Host aur.archlinux.org
  IdentityFile ~/.ssh/aur_key
  IdentitiesOnly yes
  User aur
EOF
chmod 600 "$ssh_dir/config"
