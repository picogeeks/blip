use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct LoadedLatencyStats {
    pub min_ms: f64,
    pub median_ms: f64,
    pub mean_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub jitter_ms: f64,
    pub sample_count: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub timeout_count: usize,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// True statistical median of a non-empty ascending-sorted slice.
pub fn median_sorted(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    debug_assert!(n > 0);
    let mid = n / 2;
    if n % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// Hyndman & Fan Type 7 linear-interpolated percentile (matching R / NumPy / Cloudflare)
/// on a non-empty ascending-sorted slice. Avoids collapsing to `max` when `n < 20`.
pub fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    debug_assert!(n > 0);
    if n == 1 {
        return sorted[0];
    }
    let pos = p.clamp(0.0, 1.0) * (n - 1) as f64;
    let lo = (pos.floor() as usize).min(n - 1);
    let hi = (pos.ceil() as usize).min(n - 1);
    let frac = pos - lo as f64;
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

/// Compute rich loaded-latency stats from ordered `(elapsed_secs, rtt_ms)` samples.
/// Excludes samples during the initial `warmup_secs` (1.2s) when >= 4 steady-state
/// samples remain afterward (preventing severely bloated links from re-including
/// pre-saturation warmup samples); otherwise uses all valid samples.
pub fn compute_loaded_stats(
    samples: &[(f64, f64)],
    warmup_secs: f64,
) -> Option<LoadedLatencyStats> {
    compute_loaded_stats_with_timeouts(samples, warmup_secs, 0)
}

pub fn compute_loaded_stats_with_timeouts(
    samples: &[(f64, f64)],
    warmup_secs: f64,
    timeout_count: usize,
) -> Option<LoadedLatencyStats> {
    let valid: Vec<(f64, f64)> = samples
        .iter()
        .copied()
        .filter(|&(t, ms)| t.is_finite() && ms.is_finite() && ms >= 0.0)
        .collect();
    if valid.is_empty() {
        return None;
    }

    let steady: Vec<f64> = valid
        .iter()
        .filter(|&&(t, _)| t >= warmup_secs)
        .map(|&(_, ms)| ms)
        .collect();
    let ordered: Vec<f64> = if steady.len() >= 4 {
        steady
    } else {
        valid.iter().map(|&(_, ms)| ms).collect()
    };

    let n = ordered.len();
    let mean_ms = ordered.iter().sum::<f64>() / n as f64;
    let jitter_ms = if n >= 2 {
        let sum: f64 = ordered.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        sum / (n - 1) as f64
    } else {
        0.0
    };

    let mut sorted = ordered;
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let min_ms = sorted[0];
    let max_ms = sorted[n - 1];
    let median_ms = median_sorted(&sorted);
    let p95_ms = percentile_sorted(&sorted, 0.95);

    Some(LoadedLatencyStats {
        min_ms: round1(min_ms),
        median_ms: round1(median_ms),
        mean_ms: round1(mean_ms),
        p95_ms: round1(p95_ms),
        max_ms: round1(max_ms),
        jitter_ms: round1(jitter_ms),
        sample_count: n,
        timeout_count,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Rating {
    Good,
    Fair,
    Poor,
}

impl Rating {
    pub fn label(self) -> &'static str {
        match self {
            Rating::Good => "Good",
            Rating::Fair => "Fair",
            Rating::Poor => "Poor",
        }
    }

    pub fn dot(self, unicode: bool) -> &'static str {
        if unicode {
            match self {
                Rating::Good => "●",
                Rating::Fair => "◐",
                Rating::Poor => "○",
            }
        } else {
            match self {
                Rating::Good => "+",
                Rating::Fair => "~",
                Rating::Poor => "x",
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AppRating {
    pub label: &'static str,
    pub rating: Rating,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SuitabilityReport {
    pub web_streaming: AppRating,
    pub calls: AppRating,
    pub gaming: AppRating,
    pub remote_shell: AppRating,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlipScore {
    pub grade: &'static str,
    pub basis_ms: f64,
    pub down_bloat_ms: Option<f64>,
    pub up_bloat_ms: Option<f64>,
    pub p95_basis_ms: Option<f64>,
    pub tail_spike: bool,
    pub summary: &'static str,
}

pub fn grade_for_bloat(bloat_ms: f64) -> (&'static str, &'static str) {
    if bloat_ms < 5.0 {
        (
            "A+",
            "Rock-solid under load — virtually zero queueing delay",
        )
    } else if bloat_ms < 30.0 {
        ("A", "Excellent — smooth gaming, calls, and remote work")
    } else if bloat_ms < 60.0 {
        ("B", "Good — minor spikes possible under full saturation")
    } else if bloat_ms < 200.0 {
        ("C", "Fair — noticeable lag during big downloads/uploads")
    } else if bloat_ms < 400.0 {
        ("D", "Poor — calls and games likely stutter under load")
    } else {
        ("F", "Severe bufferbloat — heavy queueing delay under load")
    }
}

/// Compute `blip Score` (A+ to F, using Waveform's latency-increase thresholds on
/// median loaded delta + p95 tail-spike detection).
/// Returns `None` if neither download nor upload loaded latency is available.
pub fn compute_blip_score(
    idle_ms: f64,
    down_loaded_ms: Option<f64>,
    up_loaded_ms: Option<f64>,
    down_p95_ms: Option<f64>,
    up_p95_ms: Option<f64>,
) -> Option<BlipScore> {
    let idle = round1(idle_ms);
    let down_bloat = down_loaded_ms.map(|d| round1((round1(d) - idle).max(0.0)));
    let up_bloat = up_loaded_ms.map(|u| round1((round1(u) - idle).max(0.0)));
    let basis = match (down_bloat, up_bloat) {
        (Some(d), Some(u)) => d.max(u),
        (Some(d), None) => d,
        (None, Some(u)) => u,
        (None, None) => return None,
    };

    let (grade, summary) = grade_for_bloat(basis);

    let down_p95_bloat = down_p95_ms.map(|d| round1((round1(d) - idle).max(0.0)));
    let up_p95_bloat = up_p95_ms.map(|u| round1((round1(u) - idle).max(0.0)));
    let p95_basis = match (down_p95_bloat, up_p95_bloat) {
        (Some(d), Some(u)) => Some(d.max(u)),
        (Some(d), None) => Some(d),
        (None, Some(u)) => Some(u),
        (None, None) => None,
    };

    let tail_spike = match p95_basis {
        Some(p95) => {
            let (p95_grade, _) = grade_for_bloat(p95);
            grade_rank(p95_grade) > grade_rank(grade)
        }
        None => false,
    };

    Some(BlipScore {
        grade,
        basis_ms: basis,
        down_bloat_ms: down_bloat,
        up_bloat_ms: up_bloat,
        p95_basis_ms: p95_basis,
        tail_spike,
        summary,
    })
}

fn grade_rank(grade: &str) -> u8 {
    match grade {
        "A+" => 0,
        "A" => 1,
        "B" => 2,
        "C" => 3,
        "D" => 4,
        _ => 5,
    }
}

/// Evaluate transparent, rule-based suitability ratings for common workloads.
#[allow(clippy::too_many_arguments)]
pub fn compute_suitability(
    down_mbps: f64,
    up_mbps: f64,
    idle_ms: f64,
    down_bloat_ms: Option<f64>,
    up_bloat_ms: Option<f64>,
    p95_bloat_ms: Option<f64>,
    jitter_ms: Option<f64>,
    loss_pct: Option<f64>,
) -> SuitabilityReport {
    let has_bloat = down_bloat_ms.is_some() || up_bloat_ms.is_some();
    let bloat = match (down_bloat_ms, up_bloat_ms) {
        (Some(d), Some(u)) => d.max(u),
        (Some(d), None) => d,
        (None, Some(u)) => u,
        (None, None) => 0.0,
    };
    let bloat_dir = match (down_bloat_ms, up_bloat_ms) {
        (Some(d), Some(u)) if u > d => "up bloat",
        (Some(_), _) => "down bloat",
        (None, Some(_)) => "up bloat",
        (None, None) => "bloat",
    };
    let p95_bloat = p95_bloat_ms.unwrap_or(bloat);
    let jitter = jitter_ms.unwrap_or(0.0);
    let loss = loss_pct.unwrap_or(0.0);
    let unmeasured_reason = || (!has_bloat).then(|| "bloat n/a".to_string());

    // Web & 4K Streaming
    let web_streaming = if down_mbps >= 25.0 && loss <= 1.0 {
        AppRating {
            label: "Web/4K",
            rating: Rating::Good,
            reason: None,
        }
    } else if down_mbps >= 10.0 && loss <= 3.0 {
        let reason = if down_mbps < 25.0 {
            format!("down {down_mbps:.1} Mbps")
        } else {
            format!("loss {loss:.1}%")
        };
        AppRating {
            label: "Web/4K",
            rating: Rating::Fair,
            reason: Some(reason),
        }
    } else {
        let reason = if down_mbps < 10.0 {
            format!("down {down_mbps:.1} Mbps")
        } else {
            format!("loss {loss:.1}%")
        };
        AppRating {
            label: "Web/4K",
            rating: Rating::Poor,
            reason: Some(reason),
        }
    };

    // Voice & Video Calls
    let calls = if down_mbps >= 5.0
        && up_mbps >= 3.0
        && idle_ms < 150.0
        && bloat < 60.0
        && jitter < 25.0
        && loss < 1.0
    {
        AppRating {
            label: "Calls",
            rating: Rating::Good,
            reason: unmeasured_reason(),
        }
    } else if down_mbps >= 2.0
        && up_mbps >= 1.0
        && idle_ms < 250.0
        && bloat < 150.0
        && jitter < 50.0
        && loss < 2.5
    {
        let reason = if bloat >= 60.0 {
            format!("{bloat_dir} +{bloat:.0} ms")
        } else if idle_ms >= 150.0 {
            format!("idle {idle_ms:.0} ms")
        } else if jitter >= 25.0 {
            format!("jitter {jitter:.1} ms")
        } else if loss >= 1.0 {
            format!("loss {loss:.1}%")
        } else if up_mbps < 3.0 {
            format!("up {up_mbps:.1} Mbps")
        } else {
            format!("down {down_mbps:.1} Mbps")
        };
        AppRating {
            label: "Calls",
            rating: Rating::Fair,
            reason: Some(reason),
        }
    } else {
        let reason = if bloat >= 150.0 {
            format!("{bloat_dir} +{bloat:.0} ms")
        } else if idle_ms >= 250.0 {
            format!("idle {idle_ms:.0} ms")
        } else if loss >= 2.5 {
            format!("loss {loss:.1}%")
        } else if jitter >= 50.0 {
            format!("jitter {jitter:.1} ms")
        } else if up_mbps < 1.0 {
            format!("up {up_mbps:.1} Mbps")
        } else {
            format!("down {down_mbps:.1} Mbps")
        };
        AppRating {
            label: "Calls",
            rating: Rating::Poor,
            reason: Some(reason),
        }
    };

    // Low-Latency Gaming
    let gaming = if down_mbps >= 5.0
        && up_mbps >= 1.0
        && idle_ms < 50.0
        && bloat < 30.0
        && p95_bloat < 60.0
        && jitter < 15.0
        && loss == 0.0
    {
        AppRating {
            label: "Gaming",
            rating: Rating::Good,
            reason: unmeasured_reason(),
        }
    } else if down_mbps >= 2.0
        && up_mbps >= 0.5
        && idle_ms < 90.0
        && bloat < 60.0
        && p95_bloat < 120.0
        && jitter < 30.0
        && loss < 1.0
    {
        let reason = if bloat >= 30.0 {
            format!("{bloat_dir} +{bloat:.0} ms")
        } else if p95_bloat >= 60.0 {
            format!("p95 +{p95_bloat:.0} ms")
        } else if idle_ms >= 50.0 {
            format!("idle {idle_ms:.0} ms")
        } else if jitter >= 15.0 {
            format!("jitter {jitter:.1} ms")
        } else if loss > 0.0 {
            format!("loss {loss:.1}%")
        } else if up_mbps < 1.0 {
            format!("up {up_mbps:.1} Mbps")
        } else {
            format!("down {down_mbps:.1} Mbps")
        };
        AppRating {
            label: "Gaming",
            rating: Rating::Fair,
            reason: Some(reason),
        }
    } else {
        let reason = if bloat >= 60.0 {
            format!("{bloat_dir} +{bloat:.0} ms")
        } else if p95_bloat >= 120.0 {
            format!("p95 +{p95_bloat:.0} ms")
        } else if idle_ms >= 90.0 {
            format!("idle {idle_ms:.0} ms")
        } else if loss >= 1.0 {
            format!("loss {loss:.1}%")
        } else if jitter >= 30.0 {
            format!("jitter {jitter:.1} ms")
        } else if up_mbps < 0.5 {
            format!("up {up_mbps:.1} Mbps")
        } else {
            format!("down {down_mbps:.1} Mbps")
        };
        AppRating {
            label: "Gaming",
            rating: Rating::Poor,
            reason: Some(reason),
        }
    };

    // SSH / RDP / VNC
    let remote_shell = if idle_ms < 100.0
        && bloat < 30.0
        && p95_bloat < 60.0
        && jitter < 20.0
        && loss < 0.5
    {
        AppRating {
            label: "SSH/RDP",
            rating: Rating::Good,
            reason: unmeasured_reason(),
        }
    } else if idle_ms < 200.0 && bloat < 80.0 && p95_bloat < 150.0 && jitter < 40.0 && loss < 1.5 {
        let reason = if p95_bloat >= 60.0 {
            format!("p95 +{p95_bloat:.0} ms")
        } else if bloat >= 30.0 {
            format!("{bloat_dir} +{bloat:.0} ms")
        } else if idle_ms >= 100.0 {
            format!("idle {idle_ms:.0} ms")
        } else if jitter >= 20.0 {
            format!("jitter {jitter:.1} ms")
        } else {
            format!("loss {loss:.1}%")
        };
        AppRating {
            label: "SSH/RDP",
            rating: Rating::Fair,
            reason: Some(reason),
        }
    } else {
        let reason = if p95_bloat >= 150.0 {
            format!("p95 +{p95_bloat:.0} ms")
        } else if bloat >= 80.0 {
            format!("{bloat_dir} +{bloat:.0} ms")
        } else if idle_ms >= 200.0 {
            format!("idle {idle_ms:.0} ms")
        } else if loss >= 1.5 {
            format!("loss {loss:.1}%")
        } else {
            format!("jitter {jitter:.1} ms")
        };
        AppRating {
            label: "SSH/RDP",
            rating: Rating::Poor,
            reason: Some(reason),
        }
    };

    SuitabilityReport {
        web_streaming,
        calls,
        gaming,
        remote_shell,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GatewayReport {
    pub ip: String,
    pub idle_ms: Option<f64>,
    pub down_ms: Option<f64>,
    pub up_ms: Option<f64>,
    pub diagnosis: String,
}

fn classify_gateway_vs_upstream(inet_bloat: f64, gw_bloat: Option<f64>, is_wifi: bool) -> String {
    if inet_bloat < 30.0 {
        return "Clean — neither your router nor ISP added lag under load".to_string();
    }
    let Some(gb) = gw_bloat else {
        return "Router didn't reply to ping — can't tell local vs. ISP".to_string();
    };
    let upstream = (inet_bloat - gb).max(0.0);
    if gb >= 30.0 && (upstream < 30.0 || gb / inet_bloat >= 0.70) {
        if is_wifi {
            format!("Likely local — Wi-Fi/router (+{gb:.0} ms); ISP looks fine, try Ethernet")
        } else {
            format!("Likely local — router queue (+{gb:.0} ms); ISP looks fine, try SQM")
        }
    } else if gb < 15.0 {
        format!(
            "Likely upstream — ISP/modem lag (+{upstream:.0} ms); router stayed fast (+{gb:.0} ms)"
        )
    } else {
        format!("Mixed — router (+{gb:.0} ms) and ISP (+{upstream:.0} ms) both added lag")
    }
}

/// Direction-aware bufferbloat attribution comparing the dominant bloated direction
/// against the gateway's added latency in that same direction.
pub fn diagnose_bufferbloat_directional(
    gw_idle_ms: Option<f64>,
    gw_down_ms: Option<f64>,
    gw_up_ms: Option<f64>,
    inet_down_bloat_ms: Option<f64>,
    inet_up_bloat_ms: Option<f64>,
    is_wifi: bool,
) -> String {
    let (inet_bloat, dominant_is_down) = match (inet_down_bloat_ms, inet_up_bloat_ms) {
        (Some(d), Some(u)) => {
            if u > d {
                (u, false)
            } else {
                (d, true)
            }
        }
        (Some(d), None) => (d, true),
        (None, Some(u)) => (u, false),
        (None, None) => {
            return "Inconclusive — run [B] to check router/Wi-Fi vs. ISP".to_string();
        }
    };
    if inet_bloat < 30.0 {
        return "Clean — neither your router nor ISP added lag under load".to_string();
    }
    let Some(gw_idle) = gw_idle_ms else {
        return "Router didn't reply to ping — can't tell local vs. ISP".to_string();
    };
    let gw_d = gw_down_ms.map(|v| (v - gw_idle).max(0.0));
    let gw_u = gw_up_ms.map(|v| (v - gw_idle).max(0.0));
    let matched_gw = if dominant_is_down {
        gw_d.or(gw_u)
    } else {
        gw_u.or(gw_d)
    };
    classify_gateway_vs_upstream(inet_bloat, matched_gw, is_wifi)
}

/// Provide an evidence-based hint separating local (router/Wi-Fi) bufferbloat
/// from upstream (modem/ONT or ISP) bufferbloat.
#[cfg_attr(not(test), allow(dead_code))]
pub fn diagnose_bufferbloat(
    gw_idle_ms: Option<f64>,
    gw_down_ms: Option<f64>,
    gw_up_ms: Option<f64>,
    inet_bloat_ms: Option<f64>,
    is_wifi: bool,
) -> String {
    let Some(inet_bloat) = inet_bloat_ms else {
        return "Inconclusive — run [B] to check router/Wi-Fi vs. ISP".to_string();
    };
    if inet_bloat < 30.0 {
        return "Clean — neither your router nor ISP added lag under load".to_string();
    }
    let Some(gw_idle) = gw_idle_ms else {
        return "Router didn't reply to ping — can't tell local vs. ISP".to_string();
    };
    let gw_d = gw_down_ms.map(|v| (v - gw_idle).max(0.0));
    let gw_u = gw_up_ms.map(|v| (v - gw_idle).max(0.0));
    let gw_bloat = match (gw_d, gw_u) {
        (Some(d), Some(u)) => Some(d.max(u)),
        (Some(d), None) => Some(d),
        (None, Some(u)) => Some(u),
        (None, None) => None,
    };
    classify_gateway_vs_upstream(inet_bloat, gw_bloat, is_wifi)
}

pub fn explain_glossary() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "blip Score (A+-F)",
            "Waveform-threshold bufferbloat grade on max(down, up) median added latency (+Delta ms; p95 spikes flagged separately): A+ <5, A <30, B <60, C <200, D <400, F >=400.",
        ),
        (
            "Bufferbloat (+Delta)",
            "Loaded median latency minus Idle Ping. Measures extra lag added by full router/modem/ISP queues when your link is busy.",
        ),
        (
            "Idle Ping",
            "Median round-trip time (ms) while the network is quiet (with Cloudflare Server-Timing subtracted). Lower is snappier for gaming, calls, and SSH.",
        ),
        (
            "Jitter",
            "Average bounce between consecutive ping samples. High jitter causes robotic voice and choppy video calls.",
        ),
        (
            "Packet Loss",
            "Percent of probes that never returned (ICMP ping when reachable, automatic HTTP fallback if ICMP is blocked). Causes freezes and retransmits.",
        ),
        (
            "p95 (95th %ile)",
            "Linearly interpolated 95th percentile of loaded pings. Exposes short lag spikes missed by the median.",
        ),
        (
            "Web/4K · Calls",
            "Web/4K: >=25 Mbps down & <=1% loss. Calls: >=5/3 Mbps, idle <150 ms, bloat <60 ms, jitter <25 ms, loss <1%.",
        ),
        (
            "Gaming · SSH/RDP",
            "Gaming: >=5/1 Mbps, idle <50 ms, bloat <30 ms, p95 bloat <60 ms, jitter <15 ms, 0% loss. SSH/RDP: idle <100 ms, bloat <30 ms, p95 bloat <60 ms, jitter <20 ms, loss <0.5%.",
        ),
        (
            "If Grade is C/D/F",
            "Try Ethernet instead of Wi-Fi, re-test without VPN, or enable SQM / CAKE on your router.",
        ),
    ]
}
