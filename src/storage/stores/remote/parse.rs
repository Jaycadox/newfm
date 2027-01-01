use super::*;
fn state(s: &str) -> &str {
    match s {
        "R" => "Running",
        "S" => "Sleeping",
        "D" => "Waiting",
        "I" => "Idle",
        "T" | "t" => "Paused",
        "Z" => "Zombie",
        "X" => "Exited",
        _ => s,
    }
}
fn manager(s: &str) -> &str {
    match s {
        "user" => "User",
        "system" => "System",
        "openrc" => "OpenRC",
        "runit" => "runit",
        "flatpak-user" => "Flatpak user",
        "flatpak-system" => "Flatpak system",
        "apt" => "APT",
        "dnf" => "DNF",
        "apk" => "APK",
        "xbps" => "XBPS",
        other => other,
    }
}
pub(super) fn snapshot(view: View, data: &str) -> Result<Snapshot> {
    let mut result = Snapshot::default();
    let mut lines = data.lines();
    let header = lines.next().unwrap_or("").split('\t').collect::<Vec<_>>();
    match (view, header.as_slice()) {
        (View::Processes, ["tasks", boot, now, uid, hz]) => {
            ensure!(
                boot.len() == 36 && boot.chars().all(|c| c.is_ascii_hexdigit() || c == '-'),
                "Unexpected host identity"
            );
            result.boot = boot.to_string();
            result.uptime = now.parse()?;
            result.hz = hz.parse()?;
            result.user = Some(uid.parse()?);
            ensure!(result.uptime.is_finite() && result.uptime >= 0. && result.hz > 0);
        }
        (View::Services, ["services"]) | (View::Packages, ["packages"]) => {}
        _ => bail!("Unexpected reply. This host must allow non-interactive SSH commands."),
    }
    let mut keys = HashMap::<Subject, usize>::new();
    let mut f = Vec::with_capacity(12);
    for line in lines {
        if line.is_empty() {
            continue;
        }
        ensure!(
            line.len() < 32768 && result.records.len() < 150_000,
            "Result too large to display safely"
        );
        f.clear();
        f.extend(line.splitn(12, '\t'));
        let mut r = match (view, f.as_slice()) {
            (View::Processes, ["cpu", all, idle]) => {
                result.cpu = [all.parse()?, idle.parse()?];
                continue;
            }
            (View::Processes, ["net", rx, tx]) => {
                result.net = [rx.parse()?, tx.parse()?];
                continue;
            }
            (View::Processes, ["mem", total, free]) => {
                result.memory = total.parse()?;
                result.used = result.memory.saturating_sub(free.parse()?);
                continue;
            }
            (
                View::Processes,
                [
                    "p",
                    pid,
                    uid,
                    user,
                    rss,
                    avg,
                    status,
                    start,
                    ticks,
                    service,
                    name,
                ],
            ) => {
                let target = Subject::Process {
                    pid: pid.parse()?,
                    uid: uid.parse()?,
                    start: start.parse()?,
                };
                let mut row = Record::new(target, name, user, state(status), service);
                row.ticks = ticks.parse()?;
                row.cpu = avg.parse().unwrap_or_default();
                if !row.cpu.is_finite() || row.cpu < 0. {
                    row.cpu = 0.
                }
                row.rss = rss.parse()?;
                row
            }
            (View::Services, ["s", scope, unit, status, sub, description]) => {
                let target = Subject::Service {
                    manager: scope.to_string(),
                    unit: unit.to_string(),
                };
                let mut rec = Record::new(
                    target,
                    unit,
                    manager(scope),
                    if sub.is_empty() || *sub == "dead" || *status == "failed" {
                        status
                    } else {
                        sub
                    },
                    description,
                );
                rec.pinned = *scope == "user";
                rec
            }
            (View::Services, ["f", scope, unit, enabled]) => {
                let target = Subject::Service {
                    manager: scope.to_string(),
                    unit: unit.to_string(),
                };
                if let Some(&i) = keys.get(&target) {
                    result.records[i].version = clean(enabled);
                    continue;
                }
                let mut rec = Record::new(target, unit, manager(scope), "inactive", "");
                rec.version = clean(enabled);
                rec.pinned = *scope == "user";
                rec
            }
            (View::Packages, [kind @ ("i" | "a"), source, id, version, description]) => {
                let target = Subject::Package {
                    source: source.to_string(),
                    id: id.to_string(),
                };
                let (name, details) = if source.starts_with("flatpak-") && !description.is_empty() {
                    (*description, *id)
                } else {
                    (*id, *description)
                };
                let mut row = Record::new(
                    target,
                    name,
                    manager(source),
                    if *kind == "i" {
                        "Installed"
                    } else {
                        "Available"
                    },
                    details,
                );
                row.version = clean(version);
                row.pinned = *kind == "i";
                row
            }
            (View::Packages, ["u", source, id, version]) => {
                let target = Subject::Package {
                    source: source.to_string(),
                    id: id.to_string(),
                };
                if let Some(&i) = keys.get(&target) {
                    let r = &mut result.records[i];
                    r.state = "Update".into();
                    r.version.push_str(" → ");
                    r.version.push_str(&clean(version));
                }
                continue;
            }
            _ => continue,
        };
        if r.name.is_empty() {
            continue;
        }
        if let Some(&i) = keys.get(&r.target) {
            r.version = result.records[i].version.clone();
            result.records[i] = r;
        } else {
            keys.insert(r.target.clone(), result.records.len());
            result.records.push(r);
        }
    }
    ensure!(
        view != View::Processes || !result.records.is_empty(),
        "Process metrics are unavailable on this host"
    );
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_and_network_counters_are_measured_per_host_and_process_identity() -> Result<()> {
        let data = |t, all, idle, bytes, start, ticks| {
            format!(
                "tasks\t11111111-2222-3333-4444-555555555555\t{t}\t1000\t100\ncpu\t{all}\t{idle}\nnet\t{bytes}\t0\nmem\t1000\t425\np\t15\t1000\tartist\t500\t4.6\tS\t{start}\t{ticks}\tsound.service\tMusic"
            )
        };
        let a = snapshot(View::Processes, &data(1, 400, 200, 2000, 10, 10))?;
        let mut b = snapshot(View::Processes, &data(3, 800, 300, 4000, 10, 50))?;
        b.compare(&a);
        assert_eq!(b.records[0].cpu, 20.);
        assert_eq!(b.cores_busy, Some(75.));
        assert_eq!(b.throughput, Some((1000., 0.)));
        assert_eq!(b.used, 575);
        let mut reused = snapshot(View::Processes, &data(5, 900, 350, 6000, 20, 800))?;
        reused.compare(&b);
        assert_eq!(reused.records[0].cpu, 4.6);
        Ok(())
    }
    #[test]
    fn user_and_system_unit_names_do_not_collide_and_flatpaks_keep_their_name() -> Result<()> {
        let s = snapshot(
            View::Services,
            "services\ns\tuser\tdemo.service\tactive\trunning\tMusic\nf\tuser\tdemo.service\tenabled\nf\tsystem\tdemo.service\tdisabled",
        )?;
        assert_eq!(s.records.len(), 2);
        assert!(s.records[0].pinned);
        assert_eq!(s.records[0].version, "enabled");
        let p = snapshot(
            View::Packages,
            "packages\ni\tflatpak-user\torg.demo.Paint\t2.1\tPaint Studio\ni\tapt\tnano\t1\tEditor\nu\tapt\tnano\t2",
        )?;
        assert_eq!(p.records[0].name, "Paint Studio");
        assert_eq!(p.records[1].version, "1 → 2");
        Ok(())
    }
}
