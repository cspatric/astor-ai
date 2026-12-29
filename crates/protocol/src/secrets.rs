//! Which files are there to keep passwords and keys. Whoever allows a file to be
//! read and whoever reads it have to agree on that.

const NAMES: [&str; 24] = [
    ".envrc",
    ".netrc",
    "_netrc",
    ".pgpass",
    ".my.cnf",
    ".git-credentials",
    ".pypirc",
    ".htpasswd",
    ".vault-token",
    ".dockercfg",
    "application_default_credentials.json",
    "credentials.db",
    "credentials.json",
    "credentials.toml",
    "key4.db",
    "kubeconfig",
    "login data",
    "logins.json",
    "secrets.json",
    "secrets.toml",
    "secrets.yaml",
    "secrets.yml",
    "shadow",
    "wallet.dat",
];
const KINDS: [&str; 9] = ["env", "pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "ppk"];
const KEYS: [&str; 4] = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];
/// Of `.env`, for others to fill in.
const MODELS_OF_ENV: [&str; 6] = ["example", "sample", "template", "dist", "defaults", "schema"];
/// In the folder of SSH, all the rest is private.
const OPEN_IN_SSH: [&str; 4] = ["config", "known_hosts", "authorized_keys", ".."];
const FOLDERS: [&str; 2] = [".gnupg", ".password-store"];
/// Files with common names, private only in these folders.
const IN_FOLDER: [(&str, &str); 3] = [(".aws", "credentials"), (".kube", "config"), (".docker", "config.json")];

pub fn is_secret(path: &str) -> bool {
    let path = path.to_lowercase();
    let mut parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    let Some(name) = parts.pop() else { return false };
    let is_in = |folder: &str| parts.contains(&folder);
    let is_env =
        name.strip_prefix(".env.").is_some_and(|kind| !kind.split('.').any(|part| MODELS_OF_ENV.contains(&part)));
    let kind = name.rsplit_once('.').map_or("", |(_, kind)| kind);
    let is_public = kind == "pub";
    let is_account = kind == "json"
        && ["service-account", "service_account", "client_secret"].iter().any(|start| name.starts_with(start));
    is_env
        || is_account
        || NAMES.contains(&name)
        || KINDS.contains(&kind)
        || KEYS.iter().any(|key| name.starts_with(key)) && !is_public
        || is_in(".ssh") && !is_public && !OPEN_IN_SSH.contains(&name)
        || FOLDERS.iter().any(|folder| is_in(folder))
        || IN_FOLDER.iter().any(|(folder, file)| is_in(folder) && name == *file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_keep_secrets_are_known_by_their_place() {
        for path in [
            ".env",
            "api/.env.production",
            "./config/prod.env",
            "/home/ana/.SSH/id_ed25519",
            "~/.ssh/work",
            "id_rsa.old",
            "certs/server.key",
            "server.PEM",
            ".aws/credentials",
            "/home/ana/.kube/config",
            ".docker/config.json",
            ".gnupg/private-keys-v1.d/a",
            "service-account-prod.json",
            "~/.config/astor/config.env",
        ] {
            assert!(is_secret(path), "{path}");
        }
        for path in [
            "",
            ".",
            ".env.example",
            ".env.local.sample",
            "env",
            "src/env.rs",
            "environment.ts",
            ".ssh/config",
            "id_ed25519.pub",
            ".ssh/work.pub",
            "credentials.rs",
            "docs/secrets.md",
            ".aws/config",
            "kube/config",
            "config.json",
            "keyboard.rs",
            "monkey",
        ] {
            assert!(!is_secret(path), "{path}");
        }
    }
}
