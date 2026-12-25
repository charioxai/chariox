//! MP-08 / MP-10 / MP-11: home authority and worker materialization for native composer turns.
#[path = "skills_leased_composer/home.rs"]
pub mod home;
#[path = "skills_leased_composer/worker.rs"]
pub mod worker;
pub use home::prepare_composer_turn;
