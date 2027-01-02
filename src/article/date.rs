use chrono::{DateTime, Utc};
use gettextrs::{gettext, ngettext};

/// Formats an article timestamp relative to `now`.
///
/// Callers that need deterministic output pass the clock in; the UI passes
/// the current time at the rendering boundary.
pub(crate) fn format_date_at(time: f64, now: DateTime<Utc>) -> String {
    if time == 0.0 {
        return gettext("Unknown date");
    }

    let timestamp = time as i64;
    let Some(datetime) = DateTime::from_timestamp(timestamp, 0) else {
        return gettext("Unknown date");
    };

    let duration = now.signed_duration_since(datetime);

    if duration.num_days() == 0 {
        gettext("Today")
    } else if duration.num_days() == 1 {
        gettext("Yesterday")
    } else if duration.num_days() < 7 {
        let days = duration.num_days();
        ngettext("{} day ago", "{} days ago", days as u32).replace("{}", &days.to_string())
    } else if duration.num_weeks() < 4 {
        let weeks = duration.num_weeks();
        ngettext("{} week ago", "{} weeks ago", weeks as u32).replace("{}", &weeks.to_string())
    } else {
        datetime.format("%b %d, %Y").to_string()
    }
}
