//! Shared, UI-free logic for `avd-manager` (GUI) and `avd-mcp` (agent server).
//!
//! Everything shells out to the official Android SDK tools (`avdmanager`, `emulator`,
//! `adb`, `sdkmanager`) and reads the plain-text AVD files, so it stays compatible with
//! AVDs created by Android Studio.

pub mod apk;
pub mod avd;
pub mod device;
pub mod emulator_grpc;
pub mod packages;
pub mod sdk;
pub mod setup;
pub mod skin;
pub mod wear;

pub use apk::{ApkInfo, apk_info};
pub use avd::{Avd, CreateAvd, LaunchOptions};
pub use device::{BootInfo, RefTable, RunningEmulator, SnapNode, Snapshot, UiNode};
pub use packages::{DeviceDef, Package, SystemImage};
pub use sdk::Sdk;
pub use setup::{EnvReport, QuickSetup, QuickSetupResult};
