use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use tokio::process::Command;
use url::{Host, Url};

/// Pass credentials to libpq without placing a URL with a password on the command line.
pub fn command(program: &str, connection: &str) -> Result<Command> {
    let url = Url::parse(connection).context("parsing PostgreSQL URL")?;
    ensure!(
        matches!(url.scheme(), "postgres" | "postgresql"),
        "expected a PostgreSQL connection URL"
    );
    let decode = |value: &str| -> Result<String> {
        Ok(percent_decode_str(value).decode_utf8()?.into_owned())
    };
    let mut options = BTreeMap::new();
    if let Some(host) = url.host() {
        let host = match host {
            Host::Ipv6(address) => address.to_string(),
            _ => decode(url.host_str().unwrap_or_default())?,
        };
        options.insert("PGHOST", host);
    }
    options.insert("PGPORT", url.port().unwrap_or(5432).to_string());
    options.insert("PGUSER", decode(url.username())?);
    options.insert("PGDATABASE", decode(url.path().trim_start_matches('/'))?);
    if let Some(password) = url.password() {
        options.insert("PGPASSWORD", decode(password)?);
    }
    for (key, value) in url.query_pairs() {
        let variable = match key.as_ref() {
            "host" => "PGHOST",
            "hostaddr" => "PGHOSTADDR",
            "port" => "PGPORT",
            "user" => "PGUSER",
            "dbname" => "PGDATABASE",
            "password" => "PGPASSWORD",
            "sslmode" | "ssl-mode" => "PGSSLMODE",
            "sslrootcert" | "ssl-root-cert" | "ssl-ca" => "PGSSLROOTCERT",
            "sslcert" | "ssl-cert" => "PGSSLCERT",
            "sslkey" | "ssl-key" => "PGSSLKEY",
            "application_name" => "PGAPPNAME",
            "statement-cache-capacity" => continue,
            _ => bail!("unsupported PostgreSQL URL parameter {key}"),
        };
        options.insert(variable, value.into_owned());
    }
    for key in ["PGHOST", "PGUSER", "PGDATABASE"] {
        ensure!(
            options.get(key).is_some_and(|value| !value.is_empty()),
            "PostgreSQL URL must specify host, user and database"
        );
    }
    ensure!(
        !options["PGHOST"].contains(','),
        "specify a single PostgreSQL host"
    );
    ensure!(
        options.values().all(|value| !value.contains('\0')),
        "PostgreSQL URL contains a null byte"
    );

    let mut command = Command::new(program);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("PG") && key != "PGPASSFILE" {
            command.env_remove(key);
        }
    }
    command.envs(options);
    Ok(command)
}
