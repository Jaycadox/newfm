# Explicit request only. Use local package metadata without refreshing mirrors.
set -eu
export LC_ALL=C PAGER=cat NO_COLOR=1
printf 'packages\n'
if command -v pacman >/dev/null; then
    pacman -Sl 2>/dev/null | awk -v q="$1" 'index(tolower($2),tolower(q)) && !seen[$2]++ && ++n<=500 {printf "a\tpacman\t%s\t%s\t%s\n",$2,$3,$1}'
elif command -v apt-cache >/dev/null; then
    apt-cache pkgnames | awk -v q="$1" 'index(tolower($1),tolower(q)) && ++n<=500 {printf "a\tapt\t%s\t\t\n",$1}'
elif command -v dnf >/dev/null; then
    dnf -q --cacheonly list --available 2>/dev/null | awk -v q="$1" 'NF==3 && index(tolower($1),tolower(q)) && ++n<=500 {printf "a\tdnf\t%s\t%s\t%s\n",$1,$2,$3}'
elif command -v xbps-query >/dev/null; then
    xbps-query -Rs "$1" | awk -v q="$1" 'index(tolower($2),tolower(q)) && ++i<=500 {n=$2;sub(/-[^-]+$/,"",n);printf "a\txbps\t%s\t%s\t\n",n,substr($2,length(n)+2)}'
elif command -v apk >/dev/null; then
    apk search --no-network -q "*$1*" | awk 'NR<=500 {printf "a\tapk\t%s\t\t\n",$1}'
elif command -v zypper >/dev/null; then
    zypper --no-refresh --non-interactive search --type package "$1" | awk -F ' *[|] *' 'NF>=4 && $4=="package" && ++n<=500 {printf "a\tzypper\t%s\t\t%s\n",$2,$3}'
else
    echo "Repository search is unavailable for this package manager" >&2
    exit 1
fi
