use std::path::PathBuf;

use flowy_core::fs;
use serde::{Deserialize, Serialize};

use super::LocalEngineError;

/// Strata's foreground serve command. Other engines (Gufo, llama-server, …)
/// work by editing the template as long as they serve an OpenAI-compatible
/// `/v1` API on `$HOST:$PORT`.
pub const DEFAULT_LAUNCH_ARGS: &str =
    "serve --profile $MODEL --host $HOST --port $PORT";

pub const LOOPBACK_HOST: &str = "127.0.0.1";
/// Strata reads its inference key from this variable; it overrides the key in
/// the run config so the engine only accepts requests from this app.
const STRATA_API_KEY_ENV: &str = "STRATA_API_KEY";
const STRATA_BINARY: &str = if cfg!(windows) {
    "strata.exe"
} else {
    "strata"
};

/// User-editable launch settings for the local engine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalEngineSettings {
    /// Engine executable (`strata`, `gufo`, …).
    pub executable: String,
    /// Substituted for `$MODEL`; for Strata a run config path or saved
    /// profile name.
    pub model: String,
    /// Whitespace-separated argv template with `$MODEL`, `$HOST`, `$PORT`,
    /// and `$API_KEY` placeholders. Never passed through a shell.
    pub launch_args: String,
}

impl Default for LocalEngineSettings {
    fn default() -> Self {
        Self {
            executable: default_executable(),
            model: String::new(),
            launch_args: DEFAULT_LAUNCH_ARGS.to_owned(),
        }
    }
}

/// `strata` next to the running app binary, so a side-by-side engine works
/// without configuration.
#[must_use]
pub fn default_executable() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(STRATA_BINARY)))
        .map_or_else(String::new, |path| path.display().to_string())
}

/// Fully expanded process invocation for one engine launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalEngineCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl LocalEngineSettings {
    /// Expands the template for a loopback listener on `port`.
    ///
    /// # Errors
    /// [`LocalEngineError::MissingExecutable`] when the executable is not a
    /// file, [`LocalEngineError::MissingModel`] when the template needs
    /// `$MODEL` but none is set.
    pub fn command(
        &self,
        port: u16,
        api_key: &str,
    ) -> Result<LocalEngineCommand, LocalEngineError> {
        let program = PathBuf::from(self.executable.trim());
        if program.as_os_str().is_empty() || !fs::is_file(&program) {
            return Err(LocalEngineError::MissingExecutable(program));
        }
        let template = match self.launch_args.trim() {
            "" => DEFAULT_LAUNCH_ARGS,
            custom => custom,
        };
        let model = self.model.trim();
        if model.is_empty() && template.contains("$MODEL") {
            return Err(LocalEngineError::MissingModel);
        }
        let port = port.to_string();
        let args = template
            .split_whitespace()
            .map(|token| {
                token
                    .replace("$API_KEY", api_key)
                    .replace("$MODEL", model)
                    .replace("$HOST", LOOPBACK_HOST)
                    .replace("$PORT", &port)
            })
            .collect();
        Ok(LocalEngineCommand {
            program,
            args,
            env: vec![(STRATA_API_KEY_ENV.to_owned(), api_key.to_owned())],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_LAUNCH_ARGS, LocalEngineSettings};
    use crate::LocalEngineError;

    fn existing_executable() -> String {
        std::env::current_exe().unwrap().display().to_string()
    }

    #[test]
    fn default_template_expands_strata_serve_with_spaced_model_path() {
        let settings = LocalEngineSettings {
            executable: existing_executable(),
            model: "/models/My Qwen/strata-qwen.json".into(),
            launch_args: DEFAULT_LAUNCH_ARGS.into(),
        };
        let command = settings.command(18_080, "k3y").unwrap();
        assert_eq!(
            command.args,
            [
                "serve",
                "--profile",
                "/models/My Qwen/strata-qwen.json",
                "--host",
                "127.0.0.1",
                "--port",
                "18080",
            ]
        );
        assert_eq!(
            command.env,
            [("STRATA_API_KEY".to_owned(), "k3y".to_owned())]
        );
    }

    #[test]
    fn custom_template_supports_inline_placeholders_and_api_key() {
        let settings = LocalEngineSettings {
            executable: existing_executable(),
            model: String::new(),
            launch_args: "server --listen=$HOST:$PORT --api-key $API_KEY"
                .into(),
        };
        let command = settings.command(9, "secret").unwrap();
        assert_eq!(
            command.args,
            ["server", "--listen=127.0.0.1:9", "--api-key", "secret"]
        );
    }

    #[test]
    fn blank_template_falls_back_to_default() {
        let settings = LocalEngineSettings {
            executable: existing_executable(),
            model: "m.json".into(),
            launch_args: "   ".into(),
        };
        assert_eq!(settings.command(1, "k").unwrap().args[0], "serve");
    }

    #[test]
    fn missing_executable_or_model_is_a_configuration_error() {
        let missing_exe = LocalEngineSettings {
            executable: "/definitely/not/here/strata".into(),
            model: "m.json".into(),
            launch_args: String::new(),
        };
        let error = missing_exe.command(1, "k").unwrap_err();
        assert!(matches!(error, LocalEngineError::MissingExecutable(_)));
        assert!(error.is_configuration());

        let missing_model = LocalEngineSettings {
            executable: existing_executable(),
            model: "  ".into(),
            launch_args: String::new(),
        };
        let error = missing_model.command(1, "k").unwrap_err();
        assert!(matches!(error, LocalEngineError::MissingModel));
        assert!(error.is_configuration());
    }

    #[test]
    fn default_settings_point_at_strata_beside_the_app_binary() {
        let settings = LocalEngineSettings::default();
        let exe_dir = std::env::current_exe().unwrap();
        let exe_dir = exe_dir.parent().unwrap();
        assert!(
            std::path::Path::new(&settings.executable).starts_with(exe_dir)
        );
        assert!(settings.executable.contains("strata"));
        assert_eq!(settings.launch_args, DEFAULT_LAUNCH_ARGS);
        let restored: LocalEngineSettings =
            serde_json::from_str(r#"{"model":"m.json"}"#).unwrap();
        assert_eq!(restored.model, "m.json");
        assert_eq!(restored.launch_args, DEFAULT_LAUNCH_ARGS);
    }
}
