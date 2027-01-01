# Inventory uses the host’s installed databases. Repository lookups are explicit.
set -eu
export LC_ALL=C PAGER=cat NO_COLOR=1
printf 'packages\n'
found=
if command -v pacman >/dev/null; then
    found=1
    pacman -Q | awk '{printf "i\tpacman\t%s\t%s\t\n",$1,$2}'
    pacman -Qu 2>/dev/null | awk '$3=="->"{printf "u\tpacman\t%s\t%s\n",$1,$4}'
elif command -v dpkg-query >/dev/null; then
    found=1
    dpkg-query -W -f='i\tapt\t${binary:Package}\t${Version}\t${binary:Summary}\t${db:Status-Status}\n' |
        awk -F '\t' '$NF=="installed" {printf "%s\t%s\t%s\t%s\t%s\n",$1,$2,$3,$4,$5}'
    if command -v apt >/dev/null; then
        apt list --upgradable 2>/dev/null | awk '/\// {split($1,a,"/");printf "u\tapt\t%s\t%s\n",a[1],$2}'
    fi
elif command -v rpm >/dev/null; then
    found=1
    if command -v zypper >/dev/null; then mgr=zypper; else mgr=dnf; fi
    rpm -qa --qf "i\t$mgr\t%{NAME}\t%{VERSION}-%{RELEASE}\t%{SUMMARY}\n"
elif command -v xbps-query >/dev/null; then
    found=1
    xbps-query -l | awk '$1=="ii" {n=$2;sub(/-[^-]+$/,"",n);printf "i\txbps\t%s\t%s\t\n",n,substr($2,length(n)+2)}'
elif command -v apk >/dev/null; then
    found=1
    apk info -v | awk '{n=$1;sub(/-[^-]+-r[0-9]+$/,"",n);printf "i\tapk\t%s\t%s\t\n",n,substr($1,length(n)+2)}'
elif command -v brew >/dev/null; then
    found=1
    HOMEBREW_NO_AUTO_UPDATE=1 brew list --versions | awk '{printf "i\tbrew\t%s\t%s\t\n",$1,$2}'
fi
if command -v flatpak >/dev/null; then
    found=1
    for scope in user system; do
        flatpak list "--$scope" --app --columns=application,version,name 2>/dev/null |
            awk -v s="$scope" -F '\t' 'NF>=3{printf "i\tflatpak-%s\t%s\t%s\t%s\n",s,$1,$2,$3}'
    done
fi
if command -v snap >/dev/null; then
    found=1
    snap list 2>/dev/null | awk 'NR>1 {printf "i\tsnap\t%s\t%s\t\n",$1,$2}'
fi
test -n "$found" || { echo "No supported package inventory on this host" >&2; exit 1; }
