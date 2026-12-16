use std::{
    fs,
    io::{self, ErrorKind, Write},
    num::ParseIntError,
    path::{Path, PathBuf},
    process::ExitCode,
    str::FromStr,
};

use snafu::{OptionExt, ResultExt, Snafu};

#[cfg(all(test, unix))]
mod tests;

const STATUSES: &[&str] = &["Charging", "Discharging", "Not charging", "Full", "Unknown"];

#[derive(Debug, Snafu)]
enum Error {
    #[snafu(display("Cannot read {}: {source}", path.display()))]
    Read { path: PathBuf, source: io::Error },

    #[snafu(display("Invalid number in {}: {source}", path.display()))]
    Number {
        path: PathBuf,
        source: ParseIntError,
    },

    #[snafu(display("Invalid value in {}: {value:?}", path.display()))]
    Invalid { path: PathBuf, value: String },
}

impl Error {
    fn label(&self) -> &'static str {
        match self {
            Self::Read { source, .. } => match source.kind() {
                ErrorKind::PermissionDenied => "Permission denied",
                ErrorKind::InvalidData => "Invalid data",
                _ => "Read error",
            },
            Self::Number { .. } | Self::Invalid { .. } => "Invalid data",
        }
    }
}

fn read(path: &Path) -> Result<Option<String>, Error> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        result => result.map(Some).context(ReadSnafu { path }),
    }
}

fn choice(path: PathBuf, choices: &[&'static str]) -> Result<Option<&'static str>, Error> {
    let Some(value) = read(&path)? else {
        return Ok(None);
    };
    let text = value.trim();
    choices
        .iter()
        .copied()
        .find(|&choice| choice == text)
        .map(Some)
        .context(InvalidSnafu { path, value })
}

fn number<T: FromStr<Err = ParseIntError>>(path: PathBuf) -> Result<Option<T>, Error> {
    read(&path)?
        .map(|value| value.trim().parse().context(NumberSnafu { path }))
        .transpose()
}

fn system_battery(dir: &Path) -> Result<bool, Error> {
    let Some(kind) = read(&dir.join("type"))? else {
        return Ok(false);
    };
    if kind.trim() != "Battery" {
        return Ok(false);
    }
    // Many laptop drivers omit scope and some omit present as well.
    let scope = choice(dir.join("scope"), &["System", "Device", "Unknown"])?;
    if matches!(scope, Some("Device" | "Unknown")) {
        return Ok(false);
    }
    Ok(choice(dir.join("present"), &["0", "1"])? != Some("0"))
}

struct Power {
    watts: f64,
    source: &'static str,
}

impl Power {
    fn read(dir: &Path) -> Result<Option<Self>, Error> {
        if let Some(power) = number::<i64>(dir.join("power_now"))? {
            return Ok(Some(Self {
                watts: power as f64 / 1e6,
                source: "Measured: power_now",
            }));
        }
        let Some(current) = number::<i64>(dir.join("current_now"))? else {
            return Ok(None);
        };
        let Some(voltage) = number::<u64>(dir.join("voltage_now"))? else {
            return Ok(None);
        };
        Ok(Some(Self {
            watts: current as f64 * voltage as f64 / 1e12,
            source: "Estimated: current_now x voltage_now",
        }))
    }

    fn write(&self, out: &mut impl Write, status: &str) -> io::Result<()> {
        // Some drivers report magnitudes in both directions. Only status establishes flow.
        let (watts, flow) = match status {
            _ if self.watts == 0.0 => (0.0, ""),
            "Charging" => (self.watts.abs(), " into battery"),
            "Discharging" => (self.watts.abs(), " from battery"),
            _ => (self.watts, " (direction unknown)"),
        };
        if watts != 0.0 && watts.abs() < 0.01 {
            write!(out, "{watts:.2e}")?;
        } else {
            write!(out, "{watts:.2}")?;
        }
        writeln!(out, " W{flow} ({})", self.source)
    }
}

pub(super) fn show(root: &Path, mut out: impl Write, mut err: impl Write) -> io::Result<ExitCode> {
    let mut code = ExitCode::SUCCESS;
    let mut report = |error: Error| -> io::Result<_> {
        code = ExitCode::FAILURE;
        writeln!(err, "yaki: {error}")?;
        Ok(error.label())
    };
    let entries = fs::read_dir(root).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()
    });
    let mut names = match entries.context(ReadSnafu { path: root }) {
        Ok(names) => names,
        Err(error) => {
            report(error)?;
            return Ok(code);
        }
    };
    names.sort_unstable();

    let mut found = false;
    for name in names {
        let dir = root.join(&name);
        match system_battery(&dir) {
            Ok(true) => found = true,
            Ok(false) => continue,
            Err(error) => {
                report(error)?;
                continue;
            }
        }
        let status = match choice(dir.join("status"), STATUSES) {
            Ok(status) => status.unwrap_or("Status unavailable"),
            Err(error) => report(error)?,
        };
        write!(out, "{}: {status}, ", name.to_string_lossy())?;
        match Power::read(&dir) {
            Ok(Some(power)) => power.write(&mut out, status)?,
            Ok(None) => writeln!(out, "Unavailable")?,
            Err(error) => writeln!(out, "{}", report(error)?)?,
        }
    }
    if !found && code == ExitCode::SUCCESS {
        writeln!(out, "No system battery present.")?;
    }
    Ok(code)
}
