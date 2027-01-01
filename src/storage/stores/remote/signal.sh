# Pin the task before verifying its start time. Never fall back to kill(PID).
set -eu
exec python3 -I -c '
import os,sys,signal
boot,pid,stamp,user,sig = sys.argv[1:]
pid=int(pid)
if pid<=1 or os.geteuid()!=int(user): sys.exit(3)
if open("/proc/sys/kernel/random/boot_id").read().strip()!=boot: sys.exit(3)
fd=os.pidfd_open(pid)
path="/proc/"+str(pid)
if os.stat(path).st_uid!=int(user): sys.exit(3)
if open(path+"/stat").read().rsplit(") ",1)[1].split()[19]!=stamp: sys.exit(3)
signal.pidfd_send_signal(fd,{"STOP":signal.SIGSTOP,"CONT":signal.SIGCONT,"TERM":signal.SIGTERM,"KILL":signal.SIGKILL}[sig])
' "$1" "$2" "$3" "$4" "$5"
