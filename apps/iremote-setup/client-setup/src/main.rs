#![windows_subsystem = "windows"]

use iremote_setup_shared::{run_setup, SetupKind};

fn main() {
    run_setup(SetupKind::Client);
}
