//! `tde date`: the date picker on its own (story tde-date-picker, decision 58).
//!
//! The picker is a component for other surfaces (History's date filter is the first);
//! nothing is wired to it yet, so this command is how to see and try it. It opens the
//! popup, and when a range is chosen prints it as JSON after the terminal is restored:
//! `{"start":"2026-11-16T00:00","end":"2026-11-23T00:00"}`, half-open, local time,
//! `null` for an end that is open (all time). Cancelling prints nothing and exits 1.

use std::io::{self, IsTerminal as _};
use std::process::{Command, ExitCode};

use anyhow::Result;
use clap::Args;
use tde_adapters::fake::FAKE_NOW;
use tde_core::daterange::{Date, Preset, Range, WeekStart};
use tde_core::{Config, IconSet, Theme};
use tde_tui::{DatePicker, Look, PickOutcome, run_date_picker};

use crate::unix_now;

#[derive(Debug, Args)]
pub struct DateArgs {
    /// Use the built-in sample clock instead of today's date.
    #[arg(long)]
    fake: bool,
    /// Treat this day as today, `YYYY-MM-DD`.
    #[arg(long, value_name = "DATE", conflicts_with = "fake")]
    today: Option<Date>,
    /// The first day of the week. Defaults to `ui.week_start` in the config.
    #[arg(long, value_enum)]
    week_start: Option<WeekStartArg>,
    /// Start on a preset instead of Today.
    #[arg(long, value_enum)]
    preset: Option<PresetArg>,
    /// Start with this text in the input line.
    #[arg(long, value_name = "TEXT")]
    input: Option<String>,
    /// Start on the month grid with the cursor on this day, `YYYY-MM-DD`.
    #[arg(long, value_name = "DATE", conflicts_with_all = ["preset", "input"])]
    cursor: Option<Date>,
    /// Start a range at this day (needs --cursor), `YYYY-MM-DD`.
    #[arg(long, value_name = "DATE", requires = "cursor")]
    anchor: Option<Date>,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum WeekStartArg {
    Monday,
    Sunday,
    Saturday,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum PresetArg {
    Today,
    Yesterday,
    ThisWeek,
    LastWeek,
    Last7Days,
    Last30Days,
    ThisMonth,
    AllTime,
}

impl From<WeekStartArg> for WeekStart {
    fn from(w: WeekStartArg) -> Self {
        match w {
            WeekStartArg::Monday => Self::Monday,
            WeekStartArg::Sunday => Self::Sunday,
            WeekStartArg::Saturday => Self::Saturday,
        }
    }
}

impl From<PresetArg> for Preset {
    fn from(p: PresetArg) -> Self {
        match p {
            PresetArg::Today => Self::Today,
            PresetArg::Yesterday => Self::Yesterday,
            PresetArg::ThisWeek => Self::ThisWeek,
            PresetArg::LastWeek => Self::LastWeek,
            PresetArg::Last7Days => Self::Last7Days,
            PresetArg::Last30Days => Self::Last30Days,
            PresetArg::ThisMonth => Self::ThisMonth,
            PresetArg::AllTime => Self::AllTime,
        }
    }
}

/// Today's date on this machine: the system `date` knows the local zone, which tde
/// has no database for. Falls back to the UTC date.
fn local_today() -> Date {
    let utc = Date::from_days(unix_now().div_euclid(86_400));
    Command::new("date")
        .arg("+%F")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.parse().ok())
        .unwrap_or(utc)
}

/// The range as JSON: ISO local times, `null` where open.
fn json(range: Range) -> String {
    let side = |t: Option<tde_core::daterange::LocalDateTime>| {
        t.map_or_else(|| "null".to_owned(), |t| format!("\"{t}\""))
    };
    format!(
        "{{\"start\":{},\"end\":{}}}\n",
        side(range.start),
        side(range.end)
    )
}

pub fn run(config_path: &std::path::Path, args: &DateArgs) -> Result<ExitCode> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde date: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let config = if args.fake {
        Config::default()
    } else {
        Config::load_from(config_path)?
    };
    let today = if args.fake {
        Date::from_days(FAKE_NOW.div_euclid(86_400))
    } else {
        args.today.unwrap_or_else(local_today)
    };
    let week = args
        .week_start
        .map_or(config.ui.week_start, WeekStart::from);
    let mut picker = DatePicker::new(today, week);
    if let Some(preset) = args.preset {
        picker = picker.with_preset(preset.into());
    }
    if let Some(text) = &args.input {
        picker = picker.with_input(text);
    }
    if let Some(cursor) = args.cursor {
        picker = picker.with_cursor(cursor);
        if let Some(anchor) = args.anchor {
            picker = picker.with_anchor(anchor);
        }
    }
    let icons = if args.fake {
        IconSet::Unicode
    } else {
        config.icons.set
    };
    let theme = if args.fake {
        Theme::default()
    } else {
        Theme::from_config(&config.theme)
    };
    let look = Look::new(theme, icons);
    match run_date_picker(picker, &look)? {
        PickOutcome::Picked(range) => {
            print!("{}", json(range));
            Ok(ExitCode::SUCCESS)
        }
        _ => Ok(ExitCode::FAILURE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_iso_local_time_with_null_for_open_ends() {
        let d = |day| Date::new(2026, 11, day).expect("date");
        assert_eq!(
            json(Range::days(d(16), d(19))),
            "{\"start\":\"2026-11-16T00:00\",\"end\":\"2026-11-20T00:00\"}\n"
        );
        assert_eq!(json(Range::ALL), "{\"start\":null,\"end\":null}\n");
    }
}
