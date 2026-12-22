//! Engineering workflow in the native app. The settings section is shared by
//! General settings and the project dialog; the rest of the workflow UI lands
//! in sibling modules.
pub(crate) mod board;
mod controls;
pub(crate) mod delegation;
pub(crate) mod dialog;
pub(crate) mod gate;
pub(crate) mod metrics_text;
pub(crate) mod model;
pub(crate) mod reply;
pub(crate) mod review;
mod settings_details;
pub(crate) mod settings_section;
pub(crate) mod test_grid;
pub(crate) mod test_runs;

pub(crate) use dialog::WorkflowDialog;
pub(crate) use settings_section::WorkflowSettings;

#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod test_grid_tests;
