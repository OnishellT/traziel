//! Who this app is outside itself. A build names them (the release workflow
//! does), and without one what needs it stays out.

pub const WEBSITE: Option<&str> = option_env!("TRAZIEL_WEBSITE_URL");
/// `https://github.com/owner/name`.
pub const REPOSITORY: Option<&str> = option_env!("TRAZIEL_REPOSITORY_URL");
/// Where Traziel Host packages are published.
pub const HOST_RELEASES: Option<&str> = option_env!("TRAZIEL_HOST_RELEASES_URL");
