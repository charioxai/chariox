//! ALSA mixer controls of the phone's sound card, read and set through `amixer` (alsa-utils).

use std::collections::BTreeMap;
use std::time::Duration;

use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

const AMIXER_TIMEOUT: Duration = Duration::from_secs(10);

/// Control name -> value in the form `amixer cset` takes back: `on` / `off` for switches, the item name for an
/// enumerated control, the numbers as listed (`101` or `75,75`) for an integer one.
pub type MixerValues = BTreeMap<String, String>;

#[derive(Debug, Clone)]
pub struct AlsaMixer {
    amixer: String,
    card: String,
}

impl AlsaMixer {
    pub fn new(amixer: impl Into<String>, card: impl Into<String>) -> Self {
        Self {
            amixer: amixer.into(),
            card: card.into(),
        }
    }

    /// Every control of the card with its current value.
    pub fn read(&self) -> Result<MixerValues, DaemonError> {
        let stdout = self.run(&["contents"])?;
        Ok(parse_amixer_contents(&stdout))
    }

    pub fn set(&self, name: &str, value: &str) -> Result<(), DaemonError> {
        self.run(&["-q", "cset", &format!("name={name}"), value])
            .map(drop)
    }

    /// One signal of the card itself, such as a jack that has something in it. Costs one control, not all of them.
    pub fn card_signal(&self, name: &str) -> Result<bool, DaemonError> {
        let stdout = self.run(&["cget", &format!("iface=CARD,name={name}")])?;
        let values = parse_amixer_contents(&stdout);
        values.get(name).map(|value| value == "on").ok_or_else(|| {
            super::refuse(
                "calls_audio_mixer_failed",
                format!("This phone's sound driver does not say `{name}`."),
                false,
            )
        })
    }

    fn run(&self, args: &[&str]) -> Result<String, DaemonError> {
        let mut command = crate::process_spawn::command(&self.amixer);
        command.arg("-c").arg(&self.card).args(args);
        let output = command
            .output_with_deadline(AMIXER_TIMEOUT)
            .map_err(|error| {
                super::refuse(
                    "calls_audio_mixer_failed",
                    format!(
                        "`{} -c {} {}` could not run: {error}. Install alsa-utils on the phone.",
                        self.amixer,
                        self.card,
                        args.join(" ")
                    ),
                    true,
                )
            })?;
        if !output.status.success() {
            return Err(super::refuse(
                "calls_audio_mixer_failed",
                format!(
                    "`{} -c {} {}` failed ({}): {}",
                    self.amixer,
                    self.card,
                    args.join(" "),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
                true,
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// Parses `amixer contents`: a `numid=..,name='..'` line per control, then `; type=..`, `; Item #N 'name'` for
/// enumerated controls, and `: values=..`. Enumerated values are turned from item numbers into item names.
pub fn parse_amixer_contents(text: &str) -> MixerValues {
    let mut values = MixerValues::new();
    let mut name: Option<String> = None;
    let mut items: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("numid=") {
            name = rest
                .split_once("name='")
                .and_then(|(_, tail)| tail.strip_suffix('\''))
                .map(str::to_string);
            items.clear();
        } else if let Some(item) = line.trim_start().strip_prefix("; Item #") {
            if let Some((_, quoted)) = item.split_once(' ') {
                items.push(quoted.trim_matches('\'').to_string());
            }
        } else if let Some(raw) = line.trim_start().strip_prefix(": values=") {
            let Some(control) = name.take() else {
                continue;
            };
            let value = if items.is_empty() {
                raw.to_string()
            } else {
                raw.split(',')
                    .map(|index| {
                        index
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| items.get(i))
                            .cloned()
                            .unwrap_or_else(|| index.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            };
            values.insert(control, value);
        }
    }
    values
}
