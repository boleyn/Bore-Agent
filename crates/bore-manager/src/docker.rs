//! Docker Engine access stays inside this process. Request bodies can never
//! supply a Docker URL, image, mount, command line, or environment variable.
use std::{
    env,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::channel::Channel;
use anyhow::{Context, Result, ensure};
use axum::http::StatusCode;
use reqwest::{Client, RequestBuilder, redirect::Policy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const LABEL: &str = "bore.worker.scope";
const OWNER: &str = "bore.worker.owner";
const ICC: &str = "com.docker.network.bridge.enable_icc";
const CONTROL: &str = "/run/bore";
const API: &str = "http://localhost/v1.47";
pub const WORKER_HOSTNAME: &str = "bore-cloud";
pub const WORKER_USER: &str = "bore";
pub const MAX_BODY: usize = 140 * 1024 * 1024;

fn client(path: &Path) -> Result<Client> {
    Ok(Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .unix_socket(path.to_path_buf())
        .timeout(Duration::from_secs(30))
        .build()?)
}

pub fn valid_user(key: &str) -> bool {
    key.strip_prefix("user-").is_some_and(|id| {
        id.len() == 24
            && id
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    })
}

fn scope(volume: &str) -> String {
    // Keep home volumes and labels compatible across management upgrades.
    let digest = format!("{:x}", Sha256::digest(volume.as_bytes()));
    format!("bore-{}", &digest[..12])
}

fn check_owner(labels: &Value, scope: &str, key: &str) -> Result<()> {
    ensure!(
        labels[LABEL] == scope && labels[OWNER] == key,
        "unexpected workspace owner"
    );
    Ok(())
}

pub struct Docker {
    api: Client,
    image: String,
    socket_volume: String,
    socket_root: PathBuf,
    worker_uid: u32,
    scope: String,
    network: String,
}

async fn engine(req: RequestBuilder) -> Result<Value> {
    let response = req.send().await?.error_for_status()?;
    if response.status() == StatusCode::NO_CONTENT {
        return Ok(Value::Null);
    }
    Ok(response.json().await?)
}

async fn lookup(api: &Client, path: &str) -> Result<Option<Value>> {
    let response = api.get(format!("{API}/{path}")).send().await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    Ok(Some(response.error_for_status()?.json().await?))
}

impl Docker {
    pub async fn connect() -> Result<Self> {
        let api = client(Path::new("/var/run/docker.sock"))?;
        let hostname = env::var("HOSTNAME")?;
        ensure!(
            hostname.bytes().all(|b| b.is_ascii_hexdigit()),
            "default Docker hostname required"
        );
        let manager = engine(api.get(format!("{API}/containers/{hostname}/json"))).await?;
        let image = manager["Image"]
            .as_str()
            .context("missing immutable image ID")?
            .to_owned();
        let socket_volume = manager["Mounts"]
            .as_array()
            .and_then(|mounts| {
                mounts
                    .iter()
                    .find(|m| m["Destination"] == CONTROL && m["Type"] == "volume")
            })
            .and_then(|m| m["Name"].as_str())
            .context("missing /run/bore control volume")?
            .to_owned();
        let scope = scope(&socket_volume);
        let network = format!("{scope}-workers");
        if let Some(net) = lookup(&api, &format!("networks/{network}")).await? {
            ensure!(
                net["Labels"][LABEL] == scope && net["Options"][ICC] == "false",
                "unexpected worker network"
            );
        } else {
            engine(api.post(format!("{API}/networks/create")).json(&json!({
                "Name": network, "Driver": "bridge", "Labels": {(LABEL): scope},
                "Options": {(ICC): "false"}
            })))
            .await?;
        }
        Ok(Self {
            api,
            image,
            socket_volume,
            socket_root: PathBuf::from(CONTROL),
            worker_uid: 1000,
            scope,
            network,
        })
    }

    pub async fn recover(&self) -> Result<Vec<String>> {
        let filters = json!({"label":[format!("{LABEL}={}", self.scope)]});
        let list = engine(
            self.api
                .get(format!("{API}/containers/json?all=1"))
                .query(&[("filters", filters.to_string())]),
        )
        .await?;
        Ok(list
            .as_array()
            .context("bad container list")?
            .iter()
            .filter_map(|info| info["Labels"][OWNER].as_str())
            .filter(|key| valid_user(key))
            .map(str::to_owned)
            .collect())
    }

    fn name(&self, key: &str) -> String {
        format!("{}-{key}", self.scope)
    }

    async fn inspect(&self, key: &str) -> Result<Option<Value>> {
        let info = lookup(&self.api, &format!("containers/{}/json", self.name(key))).await?;
        if let Some(ref info) = info {
            check_owner(&info["Config"]["Labels"], &self.scope, key)?;
        }
        Ok(info)
    }

    pub fn listen(&self, key: &str) -> Result<Channel> {
        Channel::listen(&self.socket_root, key, self.worker_uid)
    }

    pub async fn status(&self, key: &str) -> Result<Option<String>> {
        if let Some(info) = self.inspect(key).await?
            && info["State"]["Running"] == true
            && info["Image"] == self.image
        {
            return Ok(Some(id(&info)?.to_owned()));
        }
        Ok(None)
    }

    async fn delete(&self, info: &Value) -> Result<()> {
        let response = self
            .api
            .delete(format!("{API}/containers/{}?force=true", id(info)?))
            .send()
            .await?;
        if response.status() != StatusCode::NOT_FOUND {
            response.error_for_status()?;
        }
        Ok(())
    }

    pub async fn remove(&self, key: &str) -> Result<()> {
        if let Some(info) = self.inspect(key).await? {
            self.delete(&info).await?;
        }
        Ok(())
    }

    fn config(&self, key: &str) -> Value {
        json!({
            "Image": self.image, "Labels": {(LABEL): self.scope, (OWNER): key},
            // Hostnames are local to each worker's UTS namespace. Docker IDs,
            // owner labels and home volume names remain distinct per account.
            "Hostname": WORKER_HOSTNAME, "User": "1000:1000",
            "Entrypoint": ["/usr/local/bin/bore-host", "worker"], "Cmd": [],
            "Env": [format!("USER={WORKER_USER}"), format!("LOGNAME={WORKER_USER}"),
                "HOME=/home/user", "FASTGPT_WORKDIR=/home/user", "BORE_CLOUD_RUNTIME=hermes", format!("BORE_WORKSPACE_KEY={key}")],
            "HostConfig": {
                "Init": true, "NetworkMode": self.network,
                "Memory": 2147483648_u64, "NanoCpus": 1000000000, "PidsLimit": 256,
                // sudo needs setuid execution. Keep the capability bounding
                // set limited to user switching, sudo audit, process and file management.
                "CapDrop": ["ALL"],
                "CapAdd": ["SETUID", "SETGID", "CHOWN", "DAC_OVERRIDE", "FOWNER", "FSETID", "KILL", "SETFCAP", "AUDIT_WRITE"],
                "Mounts": [
                    {"Type":"volume","Source":format!("{}-home", self.name(key)),"Target":"/home"},
                    {"Type":"volume","Source":self.socket_volume,"Target":"/run/worker","ReadOnly":true,"VolumeOptions":{"Subpath":key}}
                ]
            }
        })
    }

    pub async fn ensure(&self, key: &str) -> Result<String> {
        if let Some(info) = self.inspect(key).await? {
            if info["State"]["Running"] == true && info["Image"] == self.image {
                return Ok(id(&info)?.to_owned());
            }
            self.delete(&info).await?;
        }
        let name = self.name(key);
        let home = engine(self.api.post(format!("{API}/volumes/create")).json(&json!({
            "Name": format!("{name}-home"),
            "Labels": {(LABEL): self.scope, (OWNER): key}
        })))
        .await?;
        check_owner(&home["Labels"], &self.scope, key)?;
        let worker = engine(
            self.api
                .post(format!("{API}/containers/create?name={name}"))
                .json(&self.config(key)),
        )
        .await?;
        let container = id(&worker)?;
        engine(self.api.post(format!("{API}/containers/{container}/start"))).await?;
        Ok(container.to_owned())
    }
}

fn id(info: &Value) -> Result<&str> {
    info["Id"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("invalid container ID")
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
