# A reviewed package ID only. Never upgrade a distribution, refresh mirrors,
# accept unsigned packages, or authorize the local machine on behalf of a host.
set -eu
export LC_ALL=C HOMEBREW_NO_AUTO_UPDATE=1
admin() {
    if test "$(id -u)" = 0; then "$@"; else sudo -n -- "$@"; fi
}
case "$1:$3" in
    pacman:remove) admin pacman --noconfirm -R -- "$2" ;;
    pacman:*) admin pacman --noconfirm -S --needed -- "$2" ;;
    apt:remove)
        list=$(apt-get --simulate remove -- "$2")
        test "$(printf '%s\n' "$list" | grep -c '^Remv ')" = 1 || exit 4
        admin env DEBIAN_FRONTEND=noninteractive apt-get -y remove -- "$2" ;;
    apt:*) admin env DEBIAN_FRONTEND=noninteractive apt-get --no-remove -y install -- "$2" ;;
    dnf:remove) admin dnf -y --noautoremove remove -- "$2" ;;
    dnf:*) admin dnf -y "$3" -- "$2" ;;
    zypper:remove) admin zypper --non-interactive remove -- "$2" ;;
    zypper:*) admin zypper --non-interactive "$3" -- "$2" ;;
    xbps:remove) admin xbps-remove -y "$2" ;;
    xbps:*) admin xbps-install -y "$2" ;;
    apk:remove) admin apk del "$2" ;;
    apk:*) admin apk add --upgrade "$2" ;;
    snap:remove) admin snap remove "$2" ;;
    snap:update) admin snap refresh "$2" ;;
    flatpak-user:remove) flatpak --user uninstall --noninteractive --app -y "$2" ;;
    flatpak-user:update) flatpak --user update --noninteractive --app -y "$2" ;;
    flatpak-system:remove) admin flatpak --system uninstall --noninteractive --app -y "$2" ;;
    flatpak-system:update) admin flatpak --system update --noninteractive --app -y "$2" ;;
    brew:remove) brew uninstall "$2" ;;
    brew:update) brew upgrade "$2" ;;
    *) exit 3 ;;
esac
