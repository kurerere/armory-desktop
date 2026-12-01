#!/bin/bash
# Run a prebuilt Windows Rust test binary against an isolated OpenSSH device in WSL.
set -euo pipefail
umask 077
desktop=false
scenario=Native
no_tar=0
if [[ ${1:-} == --no-tar ]]; then no_tar=1; shift; fi
if [[ ${1:-} == --desktop || ${1:-} == --lifecycle || ${1:-} == --upgrade ]]; then
    desktop=true
    case $1 in
        --lifecycle) scenario=Lifecycle ;;
        --upgrade) scenario=Upgrade ;;
    esac
    pwsh=$2
    shift 2
    test -x "$pwsh"
fi
evidence=()
if $desktop && [[ $# == 3 && $2 == --evidence ]]; then
    test -d "$3"
    evidence=(-EvidenceDir "$(wslpath -w "$3")")
    set -- "$1"
fi
test "$#" -eq 1 && test -x "$1" && test "$(id -u)" -ne 0 || exit 2
case_name=commands::deployment::linux_qa::isolated_openssh_device
if ! $desktop; then
    cases=$("$1" --list | tr -d '\r')
    grep -Fxq "$case_name: test" <<< "$cases" || { echo 'Wrong Rust test executable' >&2; exit 1; }
fi
work=$(mktemp -d)
server=
cleanup() {
    if [[ -n $server ]]; then kill "$server" 2>/dev/null || :; wait "$server" 2>/dev/null || :; fi
    rm -rf -- "$work"
}
trap cleanup EXIT
mkdir -p "$work"/{etc,home/.ssh,var/lib,opt}
if [[ $scenario == Upgrade ]]; then
    registry="$work/var/lib/amr/@qa"
    mkdir -p "$registry/stage@0.9.0" "$registry/consumer@2.0.0" "$work/opt/armory-qa"
    printf '%s' 'old-stage-content' > "$work/opt/armory-qa/tool"
    printf '%s\n' '{"namespace":"qa","name":"stage","version":"0.9.0","files":["/opt/armory-qa/tool"],"scripts":{}}' > "$registry/stage@0.9.0/amr.json"
    printf '%s\n' '{"namespace":"qa","name":"consumer","version":"2.0.0","files":[],"scripts":{},"resolvedDependencies":["@qa/stage@0.9.0"]}' > "$registry/consumer@2.0.0/amr.json"
elif [[ $scenario == Lifecycle ]]; then
    mkdir "$work/opt/armory-qa"
fi
uid=$(id -u)
gid=$(id -g)
export ARMORY_QA_SSH_PASSWORD=$(openssl rand -hex 24)
export ARMORY_QA_SSH_CHALLENGE=$(openssl rand -hex 16)
mkdir "$work/opt/$ARMORY_QA_SSH_CHALLENGE"
hash=$(printf '%s\n' "$ARMORY_QA_SSH_PASSWORD" | openssl passwd -6 -stdin)
printf 'qa:x:%s:%s:Fixture:/home/qa:/bin/sh\nsshd:x:74:74::/:/bin/false\n' "$uid" "$gid" > "$work/etc/passwd"
printf 'qa:%s:19000:0:99999:7:::\n' "$hash" > "$work/etc/shadow"
printf 'qa:x:%s:\nsshd:x:74:\n' "$gid" > "$work/etc/group"
printf 'passwd: files\nshadow: files\ngroup: files\nhosts: files\n' > "$work/etc/nsswitch.conf"
printf '127.0.0.1 localhost\n' > "$work/etc/hosts"
ssh-keygen -q -N '' -t ecdsa -b 256 -f "$work/etc/host-key"
export ARMORY_QA_SSH_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
printf '[127.0.0.1]:%s %s\n' "$ARMORY_QA_SSH_PORT" "$(cut -d' ' -f1,2 "$work/etc/host-key.pub")" > "$work/home/.ssh/known_hosts"
cat > "$work/etc/sshd_config" <<EOF
ListenAddress 127.0.0.1
Port $ARMORY_QA_SSH_PORT
HostKey /etc/host-key
PidFile /tmp/sshd.pid
AllowUsers qa
PasswordAuthentication yes
PubkeyAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PermitTTY no
DisableForwarding yes
PermitUserEnvironment no
PermitUserRC no
SetEnv PATH=/qa-tools:/usr/bin:/bin
Subsystem sftp internal-sftp
EOF
mkdir "$work/tools"
cat > "$work/tools/tar" <<'EOF'
#!/bin/sh
if [ -e /qa-tools/no-tar ]; then exit 127; fi
if [ "$1" != --version ] && [ "$1" != -v ]; then printf '%s\n' unpack >> /opt/.qa-archive-operations; fi
exec /usr/bin/tar "$@"
EOF
printf '#!/bin/sh\nexit 1\n' > "$work/tools/sudo"
chmod 700 "$work/tools/tar" "$work/tools/sudo"
if (( no_tar )); then touch "$work/tools/no-tar"; fi
bwrap --die-with-parent --unshare-user --uid "$uid" --gid "$gid" \
    --unshare-pid --unshare-uts --unshare-ipc --new-session --clearenv --setenv PATH /usr/bin:/bin \
    --ro-bind "$work/tools" /qa-tools --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/sbin /sbin \
    --symlink usr/lib /lib --symlink usr/lib64 /lib64 --ro-bind "$work/etc" /etc \
    --bind "$work/var" /var --bind "$work/opt" /opt --dir /home/qa \
    --tmpfs /tmp --dir /run/sshd --proc /proc --dev /dev \
    /usr/sbin/sshd -D -e -f /etc/sshd_config 2>"$work/server.log" &
server=$!
for ((i=0;i<100;i++)); do
    if grep -q 'Server listening' "$work/server.log"; then break; fi
    if ! kill -0 "$server" 2>/dev/null; then cat "$work/server.log" >&2; exit 1; fi
    sleep 0.05
done
grep -q 'Server listening' "$work/server.log" || { cat "$work/server.log" >&2; exit 1; }
export ARMORY_QA_SSH_ROOT="$(wslpath -w "$work")"
export WSLENV="ARMORY_QA_SSH_ROOT/w:ARMORY_QA_SSH_PASSWORD/w:ARMORY_QA_SSH_CHALLENGE/w:ARMORY_QA_SSH_PORT/w"
if $desktop; then
    script=$(realpath "$(dirname "$0")/../bench-install-stages.ps1")
    run=("$pwsh" -NoProfile -File "$(wslpath -w "$script")" -Exe "$(wslpath -w "$1")" -Scenario "$scenario" "${evidence[@]}")
else
    export USERPROFILE="$(wslpath -w "$work/home")"
    export WSLENV="USERPROFILE/w:$WSLENV"
    if (( no_tar )); then
        export ARMORY_QA_NO_TAR=1
        export WSLENV="ARMORY_QA_NO_TAR/w:$WSLENV"
    fi
    run=("$1" --exact "$case_name" --ignored --nocapture)
fi
if ! "${run[@]}"; then
    cat "$work/server.log" >&2
    exit 1
fi
if (( no_tar )); then
    test ! -e "$work/opt/.qa-archive-operations"
else
    test -s "$work/opt/.qa-archive-operations"
fi
if [[ $scenario == Upgrade ]]; then
    cmp -s "$work/opt/armory-qa/tool" <(printf '%s' native-fixture)
    test -f "$registry/stage@1.0.0/amr.json" && test -f "$registry/consumer@2.0.0/amr.json" || exit 1
    test ! -e "$registry/stage@0.9.0"
else
    test ! -e "$work/opt/armory-qa/tool"
fi
test -z "$(find "$work/var" "$work/opt" \( -name '*.old' -o -name '*.new' -o -name 'tool@*' \) -print -quit)"
