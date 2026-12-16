use std::{
    env,
    os::unix::fs::{PermissionsExt, symlink},
    process,
    sync::atomic::{AtomicUsize, Ordering},
};

use super::*;

struct Supplies(PathBuf);

impl Supplies {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("yaki-{}-{id}", process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("power_supply")).unwrap();
        Self(root)
    }

    fn add(&self, name: &str, kind: &str, fields: &[(&str, &str)]) -> PathBuf {
        let dir = self.0.join(name);
        fs::create_dir(&dir).unwrap();
        symlink(&dir, self.0.join("power_supply").join(name)).unwrap();
        fs::write(dir.join("type"), kind).unwrap();
        for (key, value) in fields {
            fs::write(dir.join(key), value).unwrap();
        }
        dir
    }

    fn show(&self) -> (ExitCode, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = show(&self.0.join("power_supply"), &mut out, &mut err).unwrap();
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }
}

impl Drop for Supplies {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn reports_only_present_system_packs_in_name_order() {
    let supplies = Supplies::new();
    supplies.add("BAT0", "UPS", &[("power_now", "9000000")]);
    supplies.add("BAT1", "Battery", &[("scope", "Device")]);
    supplies.add("BAT2", "Battery", &[("present", "0")]);
    supplies.add(
        "ucsi-source",
        "USB",
        &[("current_now", "3000000"), ("voltage_now", "20000000")],
    );
    let (code, out, _) = supplies.show();
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(out, "No system battery present.\n");

    supplies.add(
        "rear",
        "Battery\n",
        &[
            ("scope", "System\n"),
            ("present", "1\n"),
            ("status", "Discharging\n"),
            ("power_now", "12340000\n"),
            ("current_now", "bad"),
        ],
    );
    supplies.add(
        "front",
        "Battery",
        &[
            ("status", "Charging"),
            ("current_now", "-2493000"),
            ("voltage_now", "16447000"),
        ],
    );
    let (code, out, err) = supplies.show();
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(err.is_empty());
    assert_eq!(
        out,
        "front: Charging, 41.00 W into battery (Estimated: current_now x voltage_now)\n\
         rear: Discharging, 12.34 W from battery (Measured: power_now)\n"
    );
}

#[test]
fn keeps_zero_small_and_missing_readings_distinct() {
    let supplies = Supplies::new();
    supplies.add(
        "idle",
        "Battery",
        &[
            ("status", "Full"),
            ("power_now", "0"),
            ("current_now", "bad"),
        ],
    );
    supplies.add("incomplete", "Battery", &[("current_now", "1000000")]);
    supplies.add("missing", "Battery", &[("status", "Not charging")]);
    supplies.add(
        "tiny",
        "Battery",
        &[("status", "Unknown"), ("power_now", "-1")],
    );
    let (code, out, _) = supplies.show();
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(
        out,
        "idle: Full, 0.00 W (Measured: power_now)\n\
         incomplete: Status unavailable, Unavailable\n\
         missing: Not charging, Unavailable\n\
         tiny: Unknown, -1.00e-6 W (direction unknown) (Measured: power_now)\n"
    );
}

#[test]
fn errors_do_not_trigger_estimates_or_hide_other_packs() {
    let supplies = Supplies::new();
    let fields = [
        ("status", "Discharging"),
        ("current_now", "-1500000"),
        ("voltage_now", "12000000"),
    ];
    let broken = supplies.add("broken", "Battery", &fields);
    fs::create_dir(broken.join("power_now")).unwrap();
    let malformed = supplies.add("malformed", "Battery", &fields);
    fs::write(malformed.join("power_now"), "oops").unwrap();
    supplies.add("working", "Battery", &fields);
    supplies.add("invalid", "Battery", &[("present", "2")]);
    let (code, out, err) = supplies.show();
    assert_eq!(code, ExitCode::FAILURE);
    assert_eq!(
        out,
        "broken: Discharging, Read error\n\
         malformed: Discharging, Invalid data\n\
         working: Discharging, 18.00 W from battery (Estimated: current_now x voltage_now)\n"
    );
    assert!(err.contains("broken/power_now"));
    assert!(err.contains("malformed/power_now"));
    assert!(err.contains("invalid/present"));
}

#[test]
fn missing_class_is_not_an_empty_battery_list() {
    let supplies = Supplies::new();
    fs::remove_dir(supplies.0.join("power_supply")).unwrap();
    let (code, out, err) = supplies.show();
    assert_eq!(code, ExitCode::FAILURE);
    assert!(out.is_empty());
    assert!(err.contains("power_supply"));
}

#[test]
fn denied_power_is_not_replaced_with_an_estimate() {
    let supplies = Supplies::new();
    let dir = supplies.add(
        "pack",
        "Battery",
        &[
            ("status", "Charging"),
            ("power_now", "5000000"),
            ("current_now", "1000000"),
            ("voltage_now", "5000000"),
        ],
    );
    let sensor = dir.join("power_now");
    fs::set_permissions(&sensor, fs::Permissions::from_mode(0o000)).unwrap();
    // Root and processes with CAP_DAC_OVERRIDE can still read this file.
    if fs::File::open(&sensor).is_ok() {
        return;
    }
    let (code, out, err) = supplies.show();
    assert_eq!(code, ExitCode::FAILURE);
    assert_eq!(out, "pack: Charging, Permission denied\n");
    assert!(err.contains("pack/power_now"));
}
