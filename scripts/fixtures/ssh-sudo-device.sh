#!/bin/bash
set -euo pipefail
umask 077
if [[ ${1:-} != --private-mounts ]]; then
    test "$(id -u)" -eq 0
    grep -qi microsoft /proc/version
    exec unshare --mount --pid --fork --mount-proc --propagation private -- \
        bash "$0" --private-mounts "$@"
fi
shift
policy=authenticated
mode=archive
observe=0
shared_lock=0
split_backup_fs=0
remote_umask=
kill_at=
reopen=0
while [[ ${1:-} == --* ]]; do
    case $1 in
        --no-tar) mode=files ;;
        --nopasswd) policy=passwordless ;;
        --deny) policy=denied ;;
        --observe-ownership) observe=1 ;;
        --shared-lock-dir) shared_lock=1 ;;
        --split-backup-fs) split_backup_fs=1 ;;
        --remote-umask=*) remote_umask=${1#*=} ;;
        --kill-at) kill_at=${2:-}; shift ;;
        --kill-at=*) kill_at=${1#*=} ;;
        --reopen-check) reopen=1 ;;
        *) exit 2 ;;
    esac
    shift
done
[[ $# == 1 ]]
if (( shared_lock )); then [[ $policy != denied && $observe == 0 ]]; fi
if (( observe )); then [[ $policy != denied ]]; fi
if (( split_backup_fs )); then [[ $policy != denied ]]; fi
if [[ -n $remote_umask ]]; then
    [[ $remote_umask =~ ^0[0-7]{2}$ && $policy != denied && $mode == files && $observe == 1 ]]
elif (( observe || shared_lock )); then
    remote_umask=022
else
    remote_umask=077
fi
if [[ -n $kill_at ]]; then
    [[ $policy != denied && $observe == 0 && $shared_lock == 0 ]]
    case $kill_at in staging|publish|registry|flush-before|flush-after) ;; *) exit 2 ;; esac
fi
if (( reopen )); then [[ $policy != denied && -z $kill_at ]]; fi
[[ -x $1 && $1 == *.exe ]]
test_exe=$1
pg=$(readlink /proc/self/ns/mnt)
[[ $pg != "$(readlink /proc/1/ns/mnt)" || $(tr '\0' ' ' </proc/1/cmdline) == *ssh-sudo-device.sh* ]]

work=$(mktemp -d /tmp/armory-sudo-fixture.XXXXXXXX)
root=$work/root
pid=
cleanup() {
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    umount -R "$root" 2>/dev/null || :
    if mountpoint -q "$root/usr" || mountpoint -q "$root/proc"; then
        printf '%s\n' 'Fixture mounts still active; private namespace will release them' >&2
        return
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
mkdir -p "$root"/{usr,etc/pam.d,dev,proc,tmp/.amr/locks,run/sshd,var/lib/amr,opt/armory-qa,home/qa,qa-tools} "$work/client/.ssh"
chmod 755 "$work" "$work/client" "$work/client/.ssh"
mount --bind "$root" "$root"
ln -s usr/bin "$root/bin"
ln -s usr/sbin "$root/sbin"
ln -s usr/lib "$root/lib"
ln -s usr/lib64 "$root/lib64"
mount --bind /usr "$root/usr"
mount -o remount,bind,ro "$root/usr"
mount -t proc proc "$root/proc"
if (( split_backup_fs )); then
    mount -t tmpfs -o mode=1777,size=64m tmpfs "$root/tmp"
    mkdir -p "$root/tmp/.amr/locks"
    test "$(stat -c '%d' "$root/tmp")" != "$(stat -c '%d' "$root/opt")"
fi
for device in null zero random urandom; do
    touch "$root/dev/$device"
    mount --bind "/dev/$device" "$root/dev/$device"
done
chmod 755 "$root" "$root/etc" "$root/etc/pam.d" "$root/opt" "$root/var" "$root/var/lib" "$root/home" "$root/run" "$root/run/sshd" "$root/dev" "$root/qa-tools"
chmod 1777 "$root/tmp"
chmod 700 "$root/opt/armory-qa" "$root/var/lib/amr" "$root/tmp/.amr" "$root/tmp/.amr/locks"
printf '%s' 'fixture sentinel' > "$root/opt/armory-qa/untouched"
export ARMORY_QA_SSH_PASSWORD=$(openssl rand -hex 24)
export ARMORY_QA_SSH_CHALLENGE=$(openssl rand -hex 16)
mkdir "$root/opt/$ARMORY_QA_SSH_CHALLENGE"
uid=19740
if (( shared_lock )); then
    chmod 755 "$root/tmp/.amr" "$root/tmp/.amr/locks"
    chown "$uid:$uid" "$root/tmp/.amr/locks"
fi
printf 'root:x:0:0:root:/root:/bin/sh\nqa:x:%s:%s:Fixture:/home/qa:/bin/sh\nsshd:x:74:74::/:/bin/false\n' "$uid" "$uid" > "$root/etc/passwd"
chown "$uid:$uid" "$root/home/qa"
printf 'root:x:0:\nqa:x:%s:\nsshd:x:74:\n' "$uid" > "$root/etc/group"
hash=$(printf '%s\n' "$ARMORY_QA_SSH_PASSWORD" | openssl passwd -6 -stdin)
printf 'root:!:19000:0:99999:7:::\nqa:%s:19000:0:99999:7:::\n' "$hash" > "$root/etc/shadow"
printf 'passwd: files\nshadow: files\ngroup: files\nhosts: files\n' > "$root/etc/nsswitch.conf"
printf '127.0.0.1 localhost\n' > "$root/etc/hosts"
chmod 644 "$root/etc/"{passwd,group,nsswitch.conf,hosts}
printf 'auth required pam_unix.so\naccount required pam_unix.so\nsession required pam_permit.so\n' > "$root/etc/pam.d/sudo"
chmod 644 "$root/etc/pam.d/sudo"
printf 'Defaults !use_pty, !requiretty, timestamp_timeout=0, secure_path="/qa-tools:/usr/bin:/bin"\nroot ALL=(ALL:ALL) ALL\n' > "$root/etc/sudoers"
case $policy in
    authenticated) printf 'qa ALL=(root) ALL\n' >> "$root/etc/sudoers" ;;
    passwordless) printf 'qa ALL=(root) NOPASSWD: ALL\n' >> "$root/etc/sudoers" ;;
esac
chmod 440 "$root/etc/sudoers"
if [[ $mode == files ]]; then
    cat > "$root/qa-tools/tar" <<'EOF'
#!/bin/sh
case "${1:-}" in
    -v|--version)
        if [ -f /tmp/armory-qa-tar-once ]; then
            rm -- /tmp/armory-qa-tar-once
            exec /usr/bin/tar --version
        fi ;;
esac
exit 127
EOF
    chmod 755 "$root/qa-tools/tar"
fi
if [[ $kill_at == flush-before ]]; then
    cat > "$root/qa-tools/sync" <<'EOF'
#!/bin/sh
: > /tmp/qa-sync-start
sleep 5
exec /usr/bin/sync
EOF
    chmod 755 "$root/qa-tools/sync"
elif [[ $kill_at == flush-after ]]; then
    cat > "$root/qa-tools/sync" <<'EOF'
#!/bin/sh
/usr/bin/sync || exit "$?"
: > /tmp/qa-sync-done
sleep 5
EOF
    chmod 755 "$root/qa-tools/sync"
fi
ssh-keygen -q -N '' -t ecdsa -b 256 -f "$root/etc/host-key"
export ARMORY_QA_SSH_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
printf '[127.0.0.1]:%s %s\n' "$ARMORY_QA_SSH_PORT" "$(cut -d' ' -f1,2 "$root/etc/host-key.pub")" > "$work/client/.ssh/known_hosts"
chmod 644 "$work/client/.ssh/known_hosts"
cat > "$root/etc/sshd_config" <<EOF
ListenAddress 127.0.0.1
Port $ARMORY_QA_SSH_PORT
HostKey /etc/host-key
PidFile /run/sshd.pid
AllowUsers qa
PasswordAuthentication yes
PubkeyAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PermitTTY no
DisableForwarding yes
PermitUserEnvironment no
PermitUserRC no
Subsystem sftp internal-sftp
EOF
(
    umask "$remote_umask"
    exec chroot "$root" /usr/sbin/sshd -D -e -f /etc/sshd_config
) 2>"$work/server.log" &
pid=$!
for ((i=0;i<100;i++)); do
    if grep -q 'Server listening' "$work/server.log"; then break; fi
    if ! kill -0 "$pid" 2>/dev/null; then cat "$work/server.log" >&2; exit 1; fi
    sleep 0.05
done
grep -q 'Server listening' "$work/server.log"
export ARMORY_QA_SUDO_POLICY=$policy ARMORY_QA_SUDO_MODE=$mode ARMORY_QA_REMOTE_UMASK=$remote_umask
export USERPROFILE=$(wslpath -w "$work/client")
export WSLENV='USERPROFILE/w:ARMORY_QA_SSH_PASSWORD/w:ARMORY_QA_SSH_CHALLENGE/w:ARMORY_QA_SSH_PORT/w:ARMORY_QA_SUDO_POLICY/w:ARMORY_QA_SUDO_MODE/w'
if (( observe )); then
    chmod 755 "$root/tmp/.amr" "$root/var/lib/amr" "$root/opt/armory-qa"
fi
if (( shared_lock )); then
    export ARMORY_QA_SHARED_LOCK=1
    export WSLENV="ARMORY_QA_SHARED_LOCK/w:$WSLENV"
fi
if (( observe )); then
    export ARMORY_QA_OWNERSHIP=1
    export WSLENV="ARMORY_QA_OWNERSHIP/w:$WSLENV"
fi
if [[ -n $kill_at || $reopen == 1 ]]; then
    askpass=$work/askpass
    printf '#!/bin/sh\nprintf "%%s\\n" "$ARMORY_QA_SSH_PASSWORD"\n' > "$askpass"
    chmod 700 "$askpass"
    ssh_reopen() {
        SSH_ASKPASS=$askpass SSH_ASKPASS_REQUIRE=force DISPLAY=:0 \
            setsid -w ssh -o LogLevel=ERROR -o StrictHostKeyChecking=yes \
            -o UserKnownHostsFile="$work/client/.ssh/known_hosts" \
            -o PreferredAuthentications=password -o PubkeyAuthentication=no \
            -o KbdInteractiveAuthentication=no -p "$ARMORY_QA_SSH_PORT" qa@127.0.0.1 "$1"
    }
    remote_state() {
        printf '%s\n' "$ARMORY_QA_SSH_PASSWORD" |
            ssh_reopen "sudo -S -u root -p '' -- sh -c 'test -f /opt/armory-qa/tool && echo payload; test -f /var/lib/amr/@qa/tool@1.0.0/amr.json && echo registry; test -e /tmp/qa-sync-start && echo sync-start; test -e /tmp/qa-sync-done && echo sync-done; true'"
    }
fi
check() {
    local message=$1
    shift
    if ! "$@"; then printf 'Fixture verification failed: %s\n' "$message" >&2; exit 1; fi
}
if (( reopen )); then
    state=$(remote_state)
    check 'fresh SSH session could not read protected state' test -z "$(grep -E '^(payload|registry|sync-start|sync-done)$' <<<"$state")"
    printf 'PASS: a fresh non-interactive SSH session authenticated, elevated through sudo and read the untouched target\n'
    exit 0
fi
if [[ -n $kill_at ]]; then
    staging_ready() {
        if [[ $mode == archive ]]; then
            find "$root/tmp/.amr" -name '@qa_tool_1.0.0.tar.gz' -print -quit | grep -q .
        else
            test -f "$root/opt/armory-qa/tool"
        fi
    }
    publish_ready() { test -f "$root/opt/armory-qa/tool"; }
    registry_ready() { test -f "$root/var/lib/amr/@qa/tool@1.0.0/amr.json"; }
    sync_started() { test -e "$root/tmp/qa-sync-start"; }
    sync_done() { test -e "$root/tmp/qa-sync-done"; }
    wait_for() {
        local predicate=$1
        for ((i=0;i<600;i++)); do
            if "$predicate"; then return 0; fi
            if ! kill -0 "$test_pid" 2>/dev/null; then return 1; fi
            sleep 0.1
        done
        return 1
    }
    expect_state() {
        if ! grep -q "^$1$" <<<"$state"; then
            printf 'Kill point %s: expected %s in reopened state: %s\n' "$kill_at" "$1" "${state:-<empty>}" >&2
            exit 1
        fi
    }
    reject_state() {
        if grep -q "^$1$" <<<"$state"; then
            printf 'Kill point %s: unexpected %s in reopened state\n' "$kill_at" "$1" >&2
            exit 1
        fi
    }
    kill_round() {
        case $1 in
            staging) predicate=staging_ready ;;
            publish) predicate=publish_ready ;;
            registry) predicate=registry_ready ;;
            flush-before) predicate=sync_started ;;
            flush-after) predicate=sync_done ;;
        esac
        "$test_exe" --exact commands::deployment::linux_qa::isolated_openssh_sudo_files --ignored --nocapture >"$work/test.log" 2>&1 &
        test_pid=$!
        if ! wait_for "$predicate"; then
            kill "$test_pid" 2>/dev/null || :
            wait "$test_pid" 2>/dev/null || :
            cat "$work/test.log" >&2
            printf 'Kill point %s was not observed\n' "$1" >&2
            exit 1
        fi
        kill -KILL "$test_pid" 2>/dev/null || :
        wait "$test_pid" 2>/dev/null || :
        state=$(remote_state)
        case $1 in
            staging)
                [[ $mode == files ]] || reject_state payload
                reject_state registry
                check 'staged archive missing' test -n "$(find "$root/tmp/.amr" -name '@qa_tool_1.0.0.tar.gz' -print -quit)"
                ;;
            publish)
                expect_state payload
                reject_state registry
                ;;
            registry)
                expect_state payload
                expect_state registry
                reject_state sync-start
                reject_state sync-done
                ;;
            flush-before)
                expect_state registry
                expect_state sync-start
                reject_state sync-done
                ;;
            flush-after)
                expect_state registry
                expect_state sync-done
                ;;
        esac
        printf 'PASS: killed at %s; a fresh SSH session observed %s\n' "$1" "$(tr '\n' ' ' <<<"$state")"
        exit 0
    }
fi
if (( observe )); then
    if ! python3 -I "$(dirname "$0")/ssh-ownership-readback.py" "$test_exe" "$root"; then
        cat "$work/server.log" >&2
        exit 1
    fi
elif [[ -n $kill_at ]]; then
    kill_round "$kill_at"
else
    if ! "$test_exe" --exact commands::deployment::linux_qa::isolated_openssh_sudo_files --ignored --nocapture; then
        cat "$work/server.log" >&2
        exit 1
    fi
fi
check 'unrelated sentinel changed' cmp -s "$root/opt/armory-qa/untouched" <(printf '%s' 'fixture sentinel')
check 'payload remains installed' test ! -e "$root/opt/armory-qa/tool"
left=$(find "$root/tmp" "$root/var/lib/amr" "$root/opt" \( -name '.amr-ssh-*' -o -name '*.old' -o -name '*.new' -o -name '*@1.0.0' -o -name '*@2.0.0' \) -print -quit)
check "temporary payload or record remains: ${left#"$root"}" test -z "$left"
if [[ $policy == denied ]]; then
    check 'hooks ran without permission' test ! -e "$root/opt/armory-qa/hooks"
else
    check 'unexpected hook trace' cmp -s "$root/opt/armory-qa/hooks" <(printf 'pre1\npost1\npre2\npost2\nprerm2\npostrm2\n')
fi
if [[ $policy != denied ]]; then
    lock_owner=0
    if (( shared_lock )); then lock_owner=$uid; fi
    check 'unexpected lock directory owner or mode' test "$(stat -c '%u:%g:%a' "$root/tmp/.amr/locks")" = "$lock_owner:$lock_owner:777"
    check 'apm.lock remains after release' test ! -e "$root/tmp/.amr/locks/apm.lock"
fi
if (( split_backup_fs )); then
    printf 'PASS: tmpfs backup storage and payload use different mounted file systems\n'
fi
printf 'PASS: real sudo, %s, %s, independent protected-file readback and cleanup\n' "$policy" "$mode"
