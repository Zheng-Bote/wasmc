//! `wasmcp secrets` and the resolution of `secret:<name>` in `config.toml` (ADR 0007, ADR 0012).

use std::env;
use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use wasmcp_dispatcher::{HostConfigFile, SECRETS_KEY_ENV};
use wasmcp_runtime::Registry;
use wasmcp_secrets::{
    KeyKind, KeyMaterial, MAX_VALUE_BYTES, SecretStoreFile, SecretsError, create_key_file,
    read_key_file, validate_name,
};
use wasmcp_telemetry::SecretString;
use zeroize::Zeroizing;

const STORE_FILE: &str = "secrets.wcfg";
const KEY_FILE: &str = "secrets.key";
const MIN_PASSPHRASE_CHARS: usize = 12;

#[derive(Debug, Subcommand)]
pub enum SecretsCommand {
    /// Create an empty store. Uses `WASMCP_SECRETS_KEY` if set, otherwise generates a key file.
    Init {
        /// Protect the store with a passphrase (asked on the terminal) instead of a key.
        #[arg(long)]
        passphrase: bool,
    },
    /// Add or replace a secret. The value is asked on the terminal or read from standard input.
    Set {
        /// Name used as `secret:<name>` in `config.toml`.
        name: String,
    },
    /// Remove a secret.
    Rm {
        /// Name of the secret.
        name: String,
    },
    /// List the names of all secrets.
    List,
}

/// Where the master key of a registry comes from.
struct KeySource {
    key_file: PathBuf,
    /// True if `config.toml` names the file; it must exist then.
    configured: bool,
}

impl KeySource {
    fn new(registry_root: &Path, config: &HostConfigFile) -> Self {
        match &config.secrets.key_file {
            Some(path) => Self {
                key_file: path.clone(),
                configured: true,
            },
            None => Self {
                key_file: registry_root.join(KEY_FILE),
                configured: false,
            },
        }
    }

    fn from_env() -> Result<Option<KeyMaterial>, String> {
        let raw = match env::var(SECRETS_KEY_ENV) {
            Ok(raw) => Zeroizing::new(raw),
            Err(env::VarError::NotPresent) => return Ok(None),
            Err(env::VarError::NotUnicode(_)) => {
                return Err(format!("{SECRETS_KEY_ENV}: expected 64 hex characters"));
            }
        };
        KeyMaterial::from_hex(&raw)
            .map(Some)
            .map_err(|e| format!("{SECRETS_KEY_ENV}: {e}"))
    }

    /// Environment, then key file, then passphrase. A source that is present but unusable is an
    /// error, never a reason to try the next one.
    fn unlock(&self, kind: KeyKind) -> Result<KeyMaterial, String> {
        if let Some(key) = Self::from_env()? {
            return Ok(key);
        }
        if self.configured || self.key_file.symlink_metadata().is_ok() {
            return read_key_file(&self.key_file).map_err(|e| e.to_string());
        }
        match kind {
            KeyKind::Raw => Err(format!(
                "the secret store needs its master key: set {SECRETS_KEY_ENV} or provide `{}`",
                self.key_file.display()
            )),
            KeyKind::Passphrase => {
                if !io::stdin().is_terminal() {
                    return Err(
                        "the secret store is protected by a passphrase, which can only be entered on a terminal; use a store with a master key for unattended starts"
                            .to_owned(),
                    );
                }
                KeyMaterial::from_passphrase(prompt("Passphrase of the secret store: ")?)
                    .map_err(|e| e.to_string())
            }
        }
    }
}

/// Reads a line from the terminal without echo. The prompt goes to the terminal device, never to
/// `stdout`.
fn prompt(text: &str) -> Result<Zeroizing<String>, String> {
    rpassword::prompt_password(text)
        .map(Zeroizing::new)
        .map_err(|e| format!("cannot read from the terminal: {e}"))
}

fn new_passphrase() -> Result<KeyMaterial, String> {
    if !io::stdin().is_terminal() {
        return Err("--passphrase needs a terminal".to_owned());
    }
    let first = prompt("New passphrase: ")?;
    if first.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(format!(
            "the passphrase needs at least {MIN_PASSPHRASE_CHARS} characters"
        ));
    }
    if *prompt("Repeat the passphrase: ")? != *first {
        return Err("the passphrases differ".to_owned());
    }
    KeyMaterial::from_passphrase(first).map_err(|e| e.to_string())
}

/// Reads a secret value: hidden on a terminal, otherwise from standard input without one
/// trailing line break.
fn read_value(name: &str) -> Result<Zeroizing<String>, String> {
    if io::stdin().is_terminal() {
        return prompt(&format!("Value of `{name}`: "));
    }
    // Reserved in advance, so that growing the buffer leaves no copy behind. Two bytes more
    // than allowed leave room for the line break.
    let limit = MAX_VALUE_BYTES + 3;
    let mut value = Zeroizing::new(String::with_capacity(limit));
    io::stdin()
        .take(limit as u64)
        .read_to_string(&mut value)
        .map_err(|_| "standard input is not readable as UTF-8 text".to_owned())?;
    if value.ends_with('\n') {
        value.pop();
        if value.ends_with('\r') {
            value.pop();
        }
    }
    Ok(value)
}

fn store_file(registry_root: &Path) -> SecretStoreFile {
    SecretStoreFile::new(registry_root.join(STORE_FILE))
}

/// Loads `config.toml` and resolves its secret references. The store is opened, and a key asked
/// for, only if there is at least one. Returns the resolved values for the redactor.
pub fn load_host_config(
    registry_root: &Path,
) -> Result<(HostConfigFile, Vec<SecretString>), String> {
    let mut config = HostConfigFile::load_optional(registry_root).map_err(|e| e.to_string())?;
    let fields = config.unresolved_secrets();
    if fields.is_empty() {
        return Ok((config, Vec::new()));
    }
    let file = store_file(registry_root);
    let store = file
        .key_kind()
        .map_err(|e| e.to_string())
        .and_then(|kind| KeySource::new(registry_root, &config).unlock(kind))
        .and_then(|key| file.load(&key).map_err(|e| e.to_string()))
        .map_err(|e| {
            format!(
                "cannot resolve the secret references in config.toml ({}): {e}",
                fields.join(", ")
            )
        })?;
    let resolved = config
        .resolve_secrets(|name| store.get(name).cloned().map(SecretString::from))
        .map_err(|e| e.to_string())?;
    Ok((config, resolved))
}

/// Runs one `wasmcp secrets` command.
pub fn run(registry_root: &Path, command: SecretsCommand) -> Result<(), String> {
    // Creates the registry directory with mode 0700 if it is missing.
    Registry::open(registry_root).map_err(|e| e.to_string())?;
    let config = HostConfigFile::load_optional(registry_root).map_err(|e| e.to_string())?;
    let source = KeySource::new(registry_root, &config);
    let file = store_file(registry_root);
    let unlock = || {
        file.key_kind()
            .map_err(|e| e.to_string())
            .and_then(|kind| source.unlock(kind))
    };
    match command {
        SecretsCommand::Init { passphrase } => init(&file, &source, passphrase),
        SecretsCommand::Set { name } => {
            validate_name(&name).map_err(|e| e.to_string())?;
            let key = unlock()?;
            // Checks the key before the value is asked for.
            file.load(&key).map_err(|e| e.to_string())?;
            let value = read_value(&name)?;
            let replaced = file
                .update(&key, |store| store.set(&name, value))
                .map_err(|e| e.to_string())?;
            let action = if replaced { "replaced" } else { "added" };
            println!("{action} secret `{name}` (use it as \"secret:{name}\" in config.toml)");
            Ok(())
        }
        SecretsCommand::Rm { name } => {
            file.update(&unlock()?, |store| store.remove(&name))
                .map_err(|e| e.to_string())?;
            println!("removed secret `{name}`");
            Ok(())
        }
        SecretsCommand::List => {
            let store = file.load(&unlock()?).map_err(|e| e.to_string())?;
            for name in store.names() {
                println!("{name}");
            }
            Ok(())
        }
    }
}

fn init(file: &SecretStoreFile, source: &KeySource, passphrase: bool) -> Result<(), String> {
    if file.path().symlink_metadata().is_ok() {
        return Err(format!("`{}` already exists", file.path().display()));
    }
    let env_key = KeySource::from_env()?;
    if passphrase {
        // Either would take precedence over the passphrase and lock the new store.
        if env_key.is_some() || source.configured || source.key_file.symlink_metadata().is_ok() {
            return Err(format!(
                "--passphrase cannot be combined with {SECRETS_KEY_ENV} or a key file (`{}`)",
                source.key_file.display()
            ));
        }
        let key = new_passphrase()?;
        file.create(|| Ok(key)).map_err(|e| e.to_string())?;
        println!(
            "created `{}` protected by a passphrase",
            file.path().display()
        );
        println!("`wasmcp serve` started by an MCP client cannot ask for it.");
        return Ok(());
    }
    if let Some(key) = env_key {
        file.create(|| Ok(key)).map_err(|e| e.to_string())?;
        println!(
            "created `{}` with the key from {SECRETS_KEY_ENV}",
            file.path().display()
        );
        return Ok(());
    }
    let mut key_created = false;
    let created = file.create(|| {
        let key = KeyMaterial::generate()?;
        create_key_file(&source.key_file, &key)?;
        key_created = true;
        Ok(key)
    });
    if let Err(e) = created {
        // Only a key file of this very call is removed; nothing is encrypted with it yet.
        if key_created {
            let _ = std::fs::remove_file(&source.key_file);
        }
        return Err(match e {
            SecretsError::AlreadyExists(path) => {
                format!("`{path}` already exists and is not overwritten")
            }
            other => other.to_string(),
        });
    }
    println!("created `{}`", file.path().display());
    println!("created key file `{}`", source.key_file.display());
    println!(
        "Back up the key file separately and keep it out of every backup or sync that contains the store: whoever has both files has the secrets."
    );
    Ok(())
}
