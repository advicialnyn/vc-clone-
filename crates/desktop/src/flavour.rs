#[cfg(all(feature = "appstore", feature = "self-update"))]
compile_error!("the App Store build cannot update itself: build it with `--no-default-features --features appstore`");
#[cfg(all(feature = "appstore", feature = "licence-dev"))]
compile_error!("`licence-dev` is not allowed in the App Store build");

pub const APP_STORE: bool = cfg!(feature = "appstore");
/// Component ids this build does not offer.
pub const LEFT_OUT: &[&str] = &[];
