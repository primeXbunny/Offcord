pub mod normal;
pub mod onboarding;
pub mod renderer;
pub mod splash;
pub mod terminal;

pub use onboarding::{prompt_first_run_username, render_onboarding, OnboardingExit};
pub use renderer::render_app;
pub use splash::{play_splash, render_splash, SplashExit};
pub use terminal::TerminalGuard;
