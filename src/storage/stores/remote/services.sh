set -eu
export LC_ALL=C SYSTEMD_PAGER=cat SYSTEMD_COLORS=0
printf 'services\n'
found=
if test -d /run/systemd/system && command -v systemctl >/dev/null; then
    for scope in user system; do
        if ! units=$(systemctl "--$scope" --plain --no-legend --no-pager --all --type=service list-units 2>/dev/null); then continue; fi
        found=1
        printf '%s\n' "$units" | awk -v s="$scope" '$1~/[.]service$/ {
            name=$1;state=$3;substate=$4;$1=$2=$3=$4="";sub(/^ +/,"")
            printf "s\t%s\t%s\t%s\t%s\t%s\n",s,name,state,substate,$0
        }'
        systemctl "--$scope" --no-legend --no-pager --type=service list-unit-files 2>/dev/null |
            awk -v s="$scope" '$1~/[.]service$/ {printf "f\t%s\t%s\t%s\n",s,$1,$2}'
    done
fi
if command -v rc-status >/dev/null && test -d /run/openrc; then
    found=1
    rc-status -a -C | awk '/^ +[^ ]+ .*\[.*\]/ {if(!seen[$1]++)printf "s\topenrc\t%s\t%s\t\t\n",$1,$3}'
    rc-update show | awk '$1!="" {printf "f\topenrc\t%s\tenabled\n",$1}'
fi
if command -v sv >/dev/null; then
    for root in /var/service /run/runit/service /service; do
        test -d "$root" || continue
        found=1
        sv status "$root"/* 2>/dev/null | awk '/^(run|down|finish): / {name=$2;sub(/^.*\//,"",name); sub(/:$/,"",name);sub(/:$/,"",$1);printf "s\trunit\t%s\t%s\t\t\n",name,$1}'
        break
    done
fi
test -n "$found" || { echo "No accessible systemd, OpenRC or runit services" >&2; exit 1; }
