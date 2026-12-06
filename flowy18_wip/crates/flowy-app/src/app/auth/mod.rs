//! Authentication screens and email OTP login controller.

mod controller;
#[cfg(test)]
mod tests;
mod view;

pub(in crate::app) use controller::{AuthController, AuthEvent};
pub(in crate::app) use view::{
    LegalModalView, LoginView, LoginViewAction, LoginViewActionHandler,
};
