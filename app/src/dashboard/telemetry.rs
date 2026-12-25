//! Host updates must not wait for a long batch of Docker statistics. Keep
//! separate baselines so users never see a repeated or interpolated Docker point.
use super::*;

#[derive(Default)]
pub(crate) struct Sampling {
    host_base: V,
    docker_series: VecDeque<V>,
    last_linux: Option<Instant>,
    last_docker: Option<Instant>,
    last_complete: Option<V>,
    period: u64,
    offset: u64,
}

fn keep(series: &mut VecDeque<V>, sample: V) {
    if series.len() >= 600 {
        series.pop_front();
    }
    series.push_back(sample);
}

impl Session {
    pub(crate) fn apply_measurement(&mut self, op: Op, mut v: V) {
        let now = Instant::now();
        let base = v
            .as_object_mut()
            .and_then(|map| map.remove("_baseline"))
            .unwrap_or_default();
        let at = self.polls.get(op).copied().unwrap_or(now);
        if op == "hostLive" {
            self.sampling.host_base = base;
            self.sampling.last_linux = Some(at);
            // Do not duplicate per-container samples in the host buffer.
            keep(&mut self.series, v.clone());
            for key in ["containers", "coverage", "filesystems", "storagePartial"] {
                if self.live.get(key).is_some() {
                    v[key] = self.live[key].take();
                }
            }
            self.live = v;
            return;
        }
        self.base = base;
        self.sampling.last_docker = Some(at);
        let coverage = &v["coverage"];
        self.sampling.offset = coverage["next"].as_u64().unwrap_or_default();
        let duration = coverage["durationMs"]
            .as_u64()
            .unwrap_or_default()
            .max(at.elapsed().as_millis() as u64);
        // Cap poll frequency when the previous scan took longer than 3 s.
        // Leave headroom for the SSH client (20 s) and the Linux rate limit.
        self.sampling.period = (duration.saturating_mul(5).div_ceil(4000)).clamp(3, 15);
        if coverage["partial"] == false {
            self.sampling.last_complete = Some(v["time"].clone());
        }
        if self.demo.is_some() {
            keep(&mut self.series, v.clone());
            self.live = v;
        } else {
            keep(
                &mut self.sampling.docker_series,
                json!({"time":v["time"],"containers":v["containers"]}),
            );
            if self.sampling.last_linux.is_none() {
                // Permit a first frame even if the host-only channel is late.
                self.live = v;
            } else {
                for key in ["containers", "coverage", "filesystems", "storagePartial"] {
                    self.live[key] = v[key].take();
                }
            }
        }
    }

    pub(crate) fn reconcile_source(&mut self) {
        if !self.source.is_empty()
            && !arr(&self.inv["containers"])
                .iter()
                .any(|c| c["id"] == self.source)
        {
            self.source.clear();
            self.past = V::Null;
            self.errors.remove("history");
            self.pending.remove("history");
            self.polls.remove("history");
        }
    }
    fn docker_interval(&self) -> u64 {
        let minimum = match self.page {
            Page::Home | Page::Performance | Page::Containers => 3,
            _ if self.drawer.is_some() => 3,
            _ => 12,
        };
        self.sampling.period.max(minimum)
    }
    pub(crate) fn sampling_warning(&self) -> Option<String> {
        let info = &self.live["coverage"];
        let issue = if self.errors.contains_key("hostLive")
            || self
                .sampling
                .last_linux
                .is_some_and(|at| at.elapsed().as_secs() > 12)
        {
            "Mesure hôte périmée".to_owned()
        } else if self.errors.contains_key("live")
            || self
                .sampling
                .last_docker
                .is_some_and(|at| at.elapsed().as_secs() > 12.max(2 * self.docker_interval()))
        {
            "Mesures Docker périmées".to_owned()
        } else if self.errors.contains_key("inventory") {
            "Inventaire indisponible".to_owned()
        } else if self.remote.is_some() && self.sampling.last_docker.is_none() {
            "Mesure Docker en cours".to_owned()
        } else if info["partial"] == true {
            match (info["measured"].as_u64(), info["expected"].as_u64()) {
                (Some(n), Some(count)) => format!("Partiel · {n}/{count}"),
                _ => "Mesures Docker indisponibles".to_owned(),
            }
        } else if self.live["storagePartial"] == true {
            "Disques partiels".to_owned()
        } else {
            return None;
        };
        Some(issue)
    }
    pub(crate) fn sampling_notice(&self, ui: &mut Ui, t: Theme) {
        if let Some(issue) = self.sampling_warning() {
            let color = t.danger();
            let mut text = issue;
            if self.live["coverage"]["partial"] == true || self.errors.contains_key("live") {
                if let Some(ts) = self.sampling.last_complete.as_ref() {
                    text.push_str(&format!(
                        " · Dernier relevé complet à {}",
                        clock(ts, "%H:%M:%S")
                    ));
                } else {
                    text.push_str(" · Aucun relevé Docker complet");
                }
                if let Some(n) = self.live["coverage"]["skipped"].as_u64().filter(|n| *n > 0) {
                    text.push_str(&format!(" · {n} différés"));
                }
            }
            ui.colored_label(color, text);
        }
        if self.page != Page::Storage {
            for disk in arr(&self.live["filesystems"])
                .iter()
                .filter(|d| critical(d))
            {
                ui.colored_label(
                    t.danger(),
                    format!(
                        "Stockage à vérifier · {} · {}",
                        s(&disk["name"]),
                        capacity_label(disk)
                    ),
                );
            }
        }
    }
    pub(crate) fn coverage_label(&self) -> String {
        let c = &self.live["coverage"];
        let mut text = format!(
            "Hôte toutes les 3 s · Docker toutes les {} s",
            self.docker_interval()
        );
        if let (Some(n), Some(count), Some(age)) = (
            c["measured"].as_u64(),
            c["expected"].as_u64(),
            self.sampling.last_docker,
        ) {
            text.push_str(&format!(
                " · {n}/{count} mesurés · relevé il y a {} s",
                age.elapsed().as_secs()
            ));
        }
        text
    }
    pub(crate) fn selected_samples(&self) -> Vec<&V> {
        let live = if self.source.is_empty() || self.demo.is_some() {
            &self.series
        } else {
            &self.sampling.docker_series
        };
        let first = live
            .front()
            .and_then(|s| s["time"].as_i64())
            .unwrap_or(i64::MAX);
        let end = live
            .back()
            .or_else(|| arr(&self.past).last())
            .and_then(|s| s["time"].as_i64())
            .unwrap_or_default();
        let cutoff = end.saturating_sub(i64::from(self.hours) * 3_600_000);
        arr(&self.past)
            .iter()
            .filter(|s| s["time"].as_i64().is_some_and(|t| t < first))
            .chain(live)
            .filter(|s| s["time"].as_i64().is_some_and(|t| t >= cutoff))
            .collect()
    }
    pub(crate) fn chart_points(&self, kind: usize) -> Vec<ChartPoint> {
        let id = short(&self.source);
        self.selected_samples()
            .into_iter()
            .map(|s| {
                let data = if !id.is_empty() && s["containers"].is_object() {
                    &s["containers"][id]
                } else {
                    s
                };
                let keys = [["cpu", "ramPercent"], ["rx", "tx"], ["read", "write"]][kind];
                let stats = &data["statistics"];
                let mean = keys.map(|k| {
                    if k == "ramPercent" {
                        ratio(data, "ram")
                    } else {
                        data[k].as_f64()
                    }
                });
                ChartPoint {
                    time: data["time"]
                        .as_i64()
                        .or_else(|| s["time"].as_i64())
                        .unwrap_or_default(),
                    mean,
                    peak: keys.map(|k| stats["peak"][k].as_f64()),
                    valid: keys.map(|k| stats["valid"][k].as_u64()),
                    expected: data["expectedSamples"].as_u64(),
                }
            })
            .collect()
    }
}

impl Pilot {
    pub(crate) fn poll_measurements(&mut self) {
        let due = |st: &Session, op: Op, interval: u64| {
            !st.pending.contains_key(op)
                && st
                    .polls
                    .get(op)
                    .is_none_or(|t| t.elapsed().as_secs() >= interval)
        };
        if !self.demo() && due(&self.state, "hostLive", 3) {
            self.call(
                "hostLive",
                json!({"hostOnly":true,"_baseline":self.state.sampling.host_base}),
            );
        }
        let st = &self.state;
        if due(st, "live", st.docker_interval()) {
            let priority = st
                .drawer
                .as_ref()
                .map_or(st.source.as_str(), |d| d.id.as_str());
            self.call(
                "live",
                json!({"_baseline":st.base,"priority":priority,"offset":st.sampling.offset}),
            );
        }
    }
}

pub(crate) struct ChartPoint {
    pub(crate) time: i64,
    pub(crate) mean: [Option<f64>; 2],
    pub(crate) peak: [Option<f64>; 2],
    pub(crate) valid: [Option<u64>; 2],
    pub(crate) expected: Option<u64>,
}

pub(crate) fn graph_caption(
    points: &[ChartPoint],
    kind: usize,
    selected: Option<i64>,
) -> Option<String> {
    let filtered = points
        .iter()
        .filter(|p| p.expected.is_some() && selected.is_none_or(|ts| ts == p.time));
    let resolution = filtered.clone().next()?.expected?;
    let peak = filtered.clone().filter_map(|p| p.peak[0]).reduce(f64::max);
    let known = filtered.clone().all(|p| p.valid[0].is_some());
    let mut stamp = String::new();
    if let Some(peak) = peak {
        let (label, value) = match kind {
            0 => ("CPU", percent(Some(peak))),
            1 => ("réception", rate(&json!(peak))),
            _ => ("lecture", rate(&json!(peak))),
        };
        stamp.push_str(&format!("Pic {label} {value}"));
    } else {
        stamp.push_str("Pic indisponible");
    }
    if known {
        let expected = filtered.clone().filter_map(|p| p.expected).sum::<u64>();
        let valid = filtered.filter_map(|p| p.valid[0]).sum::<u64>();
        stamp.push_str(&format!(" · {valid}/{expected} pts"));
    }
    Some(format!("{stamp} · {resolution} min"))
}

fn critical(disk: &V) -> bool {
    ["usedPercent", "inodePercent"]
        .iter()
        .any(|k| disk[*k].as_f64().is_some_and(|n| n >= 90.))
        || disk["available"].as_u64().is_some_and(|n| {
            n < 256 * 1024 * 1024
                && disk["total"].as_u64().unwrap_or_default() >= 1024 * 1024 * 1024
        })
}

fn capacity_label(disk: &V) -> String {
    let mut line = format!(
        "{} libres · {} utilisés",
        bytes(&disk["available"]),
        percent(disk["usedPercent"].as_f64())
    );
    if let Some(v) = disk["inodePercent"].as_f64() {
        line.push_str(&format!(" · inodes {:.0} %", v));
    }
    line
}

pub(crate) fn volume_cards(ui: &mut Ui, t: Theme, live: &V) {
    let disks = arr(&live["filesystems"]);
    if disks.is_empty() {
        return;
    }
    heading(ui, "Disques des services");
    for d in disks {
        t.panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let names = |field: &str| {
                arr(&d[field])
                    .iter()
                    .filter_map(V::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            heading(ui, s(&d["name"]));
            ui.label(names("roles"));
            let color = if critical(d) { t.danger() } else { t.body };
            ui.colored_label(color, capacity_label(d));
            if let Some(n) = d["freeInodes"].as_u64() {
                ui.label(format!("{n} inodes disponibles"));
            }
            let services = names("services");
            if !services.is_empty() {
                CollapsingHeader::new(format!(
                    "Services concernés ({})",
                    arr(&d["services"]).len()
                ))
                .id_salt(("disk-services", s(&d["name"])))
                .show(ui, |ui| {
                    ui.label(services);
                });
            }
            if arr(&d["mounts"]).len() > 1 {
                ui.label(names("mounts"));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_refresh_does_not_replace_docker_coverage_or_duplicate_points() {
        let mut st = Session {
            hours: 1,
            ..Default::default()
        };
        st.apply_measurement("live",json!({"time":10,"coverage":{"expected":2,"measured":2,"partial":false},"containers":{"abcdef012345":{"cpu":8}}}));
        st.apply_measurement("hostLive", json!({"time":11,"cpu":50}));
        st.apply_measurement("live",json!({"time":12,"cpu":100,"coverage":{"expected":2,"measured":1,"partial":true,"durationMs":8043},"containers":{"abcdef012345":{"cpu":12}}}));
        assert_eq!(st.live["cpu"], 50);
        assert_eq!(st.sampling.last_complete, Some(json!(10)));
        assert_eq!(st.docker_interval(), 11);
        assert_eq!(st.sampling_warning().as_deref(), Some("Partiel · 1/2"));
        st.apply_measurement("hostLive", json!({"time":13,"cpu":49}));
        st.apply_measurement("hostLive", json!({"time":14,"cpu":55}));
        assert_eq!(st.live["containers"]["abcdef012345"]["cpu"], 12);
        assert_eq!(st.chart_points(0).len(), 3);
        st.source = "abcdef012345".into();
        assert_eq!(st.chart_points(0).len(), 2);
        st.sampling.last_docker = Some(Instant::now() - Duration::from_secs(30));
        assert!(st.sampling_warning().unwrap().contains("périmées"));
    }
    #[test]
    fn recreated_containers_clear_source_and_drop_pending_history() {
        let mut app = Pilot::new(&Context::default());
        let st = &mut app.state;
        st.source = "123456789abc".into();
        st.inv = json!({"containers":[{"id":"123456789abc","name":"media"}]});
        st.past = json!([{"cpu":95,"time":10}]);
        st.pending.insert("history", 2);
        st.pending.insert("inventory", 3);
        app.received(
            "inventory",
            3,
            Ok(json!({"containers":[{"id":"123456789def","name":"media"}]})),
        );
        assert!(app.state.source.is_empty());
        app.received("history", 2, Ok(json!([{"cpu":67,"time":12}])));
        assert!(app.state.past.is_null());
    }

    #[test]
    fn filters_and_count_agree_on_health() {
        let theme = Theme::new(true);
        for (c, index, ready, label) in [
            (
                json!({"state":"running","health":"unhealthy"}),
                3,
                false,
                "Défaillant",
            ),
            (
                json!({"state":"running","health":"starting"}),
                4,
                false,
                "Démarrage",
            ),
            (
                json!({"state":"running","health":"healthy"}),
                1,
                true,
                "Sain",
            ),
            (json!({"state":"running"}), 5, true, "Sans sonde"),
            (json!({"state":"paused"}), 2, false, "En pause"),
            (json!({"state":"restarting"}), 3, false, "Redémarrage"),
            (json!({}), 6, false, "Inconnu"),
        ] {
            assert_eq!(available(&c), ready);
            assert_eq!(status(&c, theme).0, label);
            assert_eq!(
                (1..FILTERS.len())
                    .filter(|i| matches_state(&c, *i))
                    .collect::<Vec<_>>(),
                [index]
            );
        }
    }

    #[test]
    fn chart_keeps_observed_peaks_at_all_resolutions() {
        for expected in [1, 15, 60] {
            let st = Session {
                hours: 720,
                past: json!([{"time":100,"cpu":11.5,"expectedSamples":expected,"statistics":{"peak":{"cpu":100},"valid":{"cpu":1}}}]),
                ..Default::default()
            };
            let points = st.chart_points(0);
            assert_eq!(points[0].mean[0], Some(11.5));
            let caption = graph_caption(&points, 0, None).unwrap();
            assert!(caption.contains("100 %") && caption.contains(&format!("1/{expected} pts")));
        }
    }
}
