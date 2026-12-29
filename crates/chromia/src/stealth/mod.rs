//! Stealth fingerprint profiles for chromia.
//!
//! Provides consistent browser identities — UA string, screen, locale,
//! GPU vendor/renderer, TLS impersonation label, behavioural input model
//! — so the engine reports a coherent "I am Chrome 160 on macOS" surface
//! rather than a default headless fingerprint.

pub mod behavior;
pub mod config;
pub mod generator;
pub mod gpu;
pub mod humanize;
pub mod presets;
pub mod profile;
pub mod ua_ch;

pub use behavior::{BehaviorProfile, Handedness, MousePoint, ScrollStyle, WheelTick};
pub use config::{ConfigError, ConfigFormat};
pub use generator::{
    BayesianNetwork, BayesianNode, FingerprintGenerator, FingerprintMetadata, GeneratedFingerprint,
    GeneratorConstraints, GeneratorError,
};
pub use gpu::GpuProfile;
pub use presets::*;
pub use profile::{DeviceClass, StealthProfile};
pub use ua_ch::BrandVersion;
