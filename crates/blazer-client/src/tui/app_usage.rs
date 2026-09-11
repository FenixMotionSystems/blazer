//! `/usage` — what this turn is spending, in whichever currency applies.
//!
//! A turn spends **one of two things, never both**: a share of a subscription
//! window, or money. The report shows whichever the active provider can
//! actually account for, and says plainly when it can account for neither —
//! which is the ordinary case for a local model and for most providers.

use super::*;
use blazer_common::usage::{pressure_of, UsagePressure, UsageWindow};

impl App {
    /// The body of `/usage`.
    pub(super) fn usage_report(&self) -> String {
        let provider = Self::current_client_direct_provider_id()
            .unwrap_or_else(|| Self::resolved_connection_mode());
        let model = Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.model_name.or(connection.model))
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| "—".to_string());

        let mut out = format!("Uso — {provider} · {model}\n");

        if self.usage_windows.is_empty() {
            out.push_str(
                "\nEste proveedor no publica consumo de suscripción.\n\
                 Sin ventanas que mostrar: no es un fallo, es que no lo dice.\n",
            );
        } else {
            let now = chrono::Utc::now().timestamp();
            let mut windows: Vec<&UsageWindow> = self.usage_windows.iter().collect();
            windows.sort_by_key(|window| window.window_minutes);
            for window in windows {
                out.push('\n');
                out.push_str(&format_window(window, now));
            }
            out.push('\n');
        }

        out.push_str(&format!("\nContexto   {}\n", self.context_usage_text()));
        out
    }
}

/// One line per window: cuánto queda, y cuándo vuelve.
fn format_window(window: &UsageWindow, now_unix: i64) -> String {
    let mark = match pressure_of(window.used_percent) {
        UsagePressure::Critical => "!!",
        UsagePressure::Warn => "! ",
        UsagePressure::Calm => "  ",
    };
    let reset = match window.resets_in_secs(now_unix) {
        Some(secs) => format!("  vuelve en {}", humanize_secs(secs)),
        // Either the provider did not say, or the moment has passed and the
        // next answer will carry a fresh one. Both are better left blank than
        // guessed at.
        None => String::new(),
    };
    format!(
        "{mark}{:<6} queda {:>5.0}%   (ventana de {}){reset}",
        window.label,
        window.remaining_percent(),
        humanize_minutes(window.window_minutes),
    )
}

/// `9315` → `2 h 35 min`. Rounded down: a countdown that rounds up promises
/// time the user does not have.
fn humanize_secs(secs: i64) -> String {
    let minutes = secs / 60;
    let (days, rest) = (minutes / 1440, minutes % 1440);
    let (hours, mins) = (rest / 60, rest % 60);
    if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 {
        format!("{hours} h {mins} min")
    } else {
        format!("{mins} min")
    }
}

/// `10080` → `7 días`.
fn humanize_minutes(minutes: u32) -> String {
    match minutes {
        0 => "desconocida".to_string(),
        m if m % 1440 == 0 => format!("{} días", m / 1440),
        m if m % 60 == 0 => format!("{} h", m / 60),
        m => format!("{m} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(label: &str, used: f32, minutes: u32, resets: Option<i64>) -> UsageWindow {
        UsageWindow {
            label: label.into(),
            used_percent: used,
            window_minutes: minutes,
            resets_at_unix: resets,
        }
    }

    #[test]
    fn a_window_line_reports_what_is_left() {
        // Used 72 means 28 left. Codex shows the second number and so do we;
        // storing the first is a wire detail nobody should have to know.
        let line = format_window(&window("sem", 72.0, 10080, None), 0);

        assert!(line.contains("queda    28%"), "{line}");
        assert!(line.contains("7 días"), "{line}");
    }

    #[test]
    fn a_pressured_window_is_marked() {
        assert!(format_window(&window("5h", 95.0, 300, None), 0).starts_with("!!"));
        assert!(format_window(&window("5h", 80.0, 300, None), 0).starts_with("! "));
        assert!(format_window(&window("5h", 10.0, 300, None), 0).starts_with("  "));
    }

    #[test]
    fn a_reset_time_becomes_a_countdown() {
        let line = format_window(&window("5h", 10.0, 300, Some(9_000)), 0);
        assert!(line.contains("vuelve en 2 h 30 min"), "{line}");
    }

    #[test]
    fn a_reset_already_past_is_left_out_rather_than_shown_negative() {
        let line = format_window(&window("5h", 10.0, 300, Some(100)), 9_999);
        assert!(!line.contains("vuelve"), "{line}");
    }

    #[test]
    fn countdowns_round_down() {
        // Rounding up promises time that is not there.
        assert_eq!(humanize_secs(119), "1 min");
        assert_eq!(humanize_secs(3_599), "59 min");
        assert_eq!(humanize_secs(3_600), "1 h 0 min");
        assert_eq!(humanize_secs(90_000), "1 d 1 h");
    }

    #[test]
    fn window_lengths_read_as_people_say_them() {
        assert_eq!(humanize_minutes(300), "5 h");
        assert_eq!(humanize_minutes(10080), "7 días");
        assert_eq!(humanize_minutes(45), "45 min");
        assert_eq!(
            humanize_minutes(0),
            "desconocida",
            "better than claiming a length the provider never gave"
        );
    }
}
