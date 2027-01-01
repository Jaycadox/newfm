set -eu
export LC_ALL=C SYSTEMD_COLORS=0
admin() {
    if test "$(id -u)" = 0; then "$@"; else sudo -n -- "$@"; fi
}
case "$1" in
    user) systemctl --user --no-ask-password "$3" -- "$2" ;;
    system) admin systemctl --system --no-ask-password "$3" -- "$2" ;;
    openrc)
        case "$3" in
            enable) admin rc-update add "$2" default ;;
            disable) admin rc-update del "$2" default ;;
            *) admin rc-service "$2" "$3" ;;
        esac ;;
    runit)
        for dir in /var/service /run/runit/service /service; do
            if test -d "$dir/$2"; then admin sv "$3" "$dir/$2"; exit; fi
        done
        exit 3 ;;
    *) exit 3 ;;
esac
