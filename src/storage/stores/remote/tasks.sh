# Linux process counters only. Never read process arguments or environments.
set -eu
export LC_ALL=C
test -r /proc/stat || { echo "This host does not expose Linux process counters" >&2; exit 1; }
read -r boot </proc/sys/kernel/random/boot_id
read -r now _ </proc/uptime
printf 'tasks\t%s\t%s\t%s\t%s\n' "$boot" "$now" "$(id -u)" "$(getconf CLK_TCK)"
awk '/^cpu / { printf "cpu\t%.0f\t%.0f\n",$2+$3+$4+$5+$6+$7+$8+$9,$5+$6;exit }' /proc/stat
awk '/^MemTotal:/ {total=$2} /^MemAvailable:/ {avail=$2} END {printf "mem\t%.0f\t%.0f\n",total*1024,avail*1024}' /proc/meminfo
awk 'NR>2 && $1!="lo:" {r+=$2;t+=$10} END {printf "net\t%.0f\t%.0f\n",r,t}' /proc/net/dev
# Use one awk instance, avoid per-process shells and tolerate disappearing PIDs.
ps -e -o pid=,uid=,user:32=,rss=,pcpu= | awk '
NF>=5 && $1~/^[0-9]+$/ {
    folder="/proc/" $1 "/"
    f=folder "stat"
    got=(getline line <f);close(f)
    if(got!=1)next
    name=line;sub(/^[0-9]+ \(/,"",name);sub(/\) [A-Za-z] .*/,"",name)
    sub(/^.*\) /,"",line)
    if(split(line,s," ")<20 || length(s[1])!=1)next
    gsub(/[[:cntrl:]]/," ",name)
    f=folder "cgroup"
    unit=""
    while((getline c < f)>0) {
        n=split(c,path,"/")
        for(i=n;i>0;i--)if(path[i]~/[.]service$/) {unit=path[i];break}
        if(unit!="")break
    }
    close(f)
    printf "p\t%s\t%s\t%s\t%.0f\t%s\t%s\t%s\t%.0f\t%s\t%s\n",$1,$2,$3,$4*1024,$5,s[1],s[20],s[12]+s[13],unit,name
}'
