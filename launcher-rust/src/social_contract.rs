//! Authenticated friendship RPC contract shared with lunarix-site.
//! No credentials, nickname claims, account directory or presence here.
use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const RPC_PATH: &str = "/rest/v1/rpc/site_social";
pub fn failure(code: &str) -> anyhow::Error {
    let safe = match code {
        "backend_pending"
        | "account_unlinked"
        | "not_authenticated"
        | "second_factor_required"
        | "not_found"
        | "self_request"
        | "already_exists"
        | "stale_request"
        | "invalid_query" => code,
        _ => "generic",
    };
    anyhow!("social:{safe}")
}

#[derive(Clone, Debug)]
pub enum Action {
    Overview,
    Search(String),
    Send(String),
    Accept(String),
    Delete(String),
}
impl Action {
    pub fn payload(&self) -> Result<Value> {
        let (action, target, id) = match self {
            Self::Overview => ("overview", None, None),
            Self::Search(q) => {
                ensure!(
                    (2..=64).contains(&q.trim().chars().count()),
                    failure("invalid_query")
                );
                ("search", Some(q.trim().to_owned()), None)
            }
            Self::Send(name) => {
                ensure!(
                    (1..=64).contains(&name.trim().chars().count()),
                    failure("not_found")
                );
                ("send", Some(name.trim().to_owned()), None)
            }
            Self::Accept(id) | Self::Delete(id) => {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 64
                        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                    failure("stale_request")
                );
                (
                    if matches!(self, Self::Accept(_)) {
                        "accept"
                    } else {
                        "delete"
                    },
                    None,
                    Some(id.clone()),
                )
            }
        };
        Ok(json!({"p_action": action, "p_target": target, "p_id": id}))
    }
    pub fn validate(&self, value: &Value) -> Result<()> {
        if let Some(code) = value.get("error").and_then(Value::as_str) {
            return Err(failure(code));
        }
        match self {
            Self::Overview => {
                FriendsData::parse(value.clone())?;
            }
            Self::Search(_) => {
                PublicPlayer::parse(value.clone())?;
            }
            _ => ensure!(
                value.get("ok") == Some(&Value::Bool(true)),
                failure("generic")
            ),
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Request {
    pub id: String,
    pub user: String,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
    Accepted,
}
#[derive(Debug, Deserialize)]
struct Edge {
    id: String,
    sender: String,
    receiver: String,
    status: Status,
}
#[derive(Debug, Deserialize)]
struct Overview {
    linked: bool,
    me: Option<String>,
    requests: Vec<Edge>,
    truncated: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct FriendsData {
    pub linked: bool,
    pub me: Option<String>,
    pub friends: Vec<Request>,
    pub incoming: Vec<Request>,
    pub outgoing: Vec<Request>,
    pub truncated: bool,
}
impl FriendsData {
    pub fn parse(value: Value) -> Result<Self> {
        let raw: Overview = serde_json::from_value(value).map_err(|_| failure("generic"))?;
        let mut data = Self {
            linked: raw.linked,
            me: raw.me.clone(),
            friends: vec![],
            incoming: vec![],
            outgoing: vec![],
            truncated: raw.truncated,
        };
        if !raw.linked {
            ensure!(
                raw.me.is_none() && raw.requests.is_empty(),
                failure("generic")
            );
            return Ok(data);
        }
        let me = raw
            .me
            .filter(|s| !s.is_empty())
            .ok_or_else(|| failure("generic"))?
            .to_lowercase();
        ensure!(raw.requests.len() <= 200, failure("generic"));
        for row in raw.requests {
            ensure!(
                !row.id.is_empty() && !row.sender.is_empty() && !row.receiver.is_empty(),
                failure("generic")
            );
            let sender = row.sender.to_lowercase() == me;
            let receiver = row.receiver.to_lowercase() == me;
            ensure!(sender != receiver, failure("generic"));
            let view = Request {
                id: row.id,
                user: if sender { row.receiver } else { row.sender },
            };
            match row.status {
                Status::Accepted => data.friends.push(view),
                Status::Pending if receiver => data.incoming.push(view),
                Status::Pending => data.outgoing.push(view),
            }
        }
        Ok(data)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicPlayer {
    pub username: String,
    pub display_name: Option<String>,
    pub bio: String,
    pub avatar_path: Option<String>,
}
impl PublicPlayer {
    pub fn parse(value: Value) -> Result<Vec<Self>> {
        #[derive(Deserialize)]
        struct Search {
            players: Vec<PublicPlayer>,
        }
        let value: Search = serde_json::from_value(value).map_err(|_| failure("generic"))?;
        ensure!(
            value.players.len() <= 20 && value.players.iter().all(|p| !p.username.is_empty()),
            failure("generic")
        );
        Ok(value.players)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overview_keeps_edge_ids_and_uses_server_identity() {
        let data = FriendsData::parse(
            json!({"linked":true,"me":"Orbit","truncated":false,"requests":[
                {"id":"41","sender":"ORBIT","receiver":"Comet","status":"accepted"},
                {"id":"42","sender":"Nova","receiver":"Orbit","status":"pending"},
                {"id":"43","sender":"Orbit","receiver":"Meteor","status":"pending"}
            ]}),
        )
        .unwrap();
        assert_eq!(
            data.friends[0],
            Request {
                id: "41".into(),
                user: "Comet".into()
            }
        );
        assert_eq!(data.incoming[0].id, "42");
        assert_eq!(data.outgoing[0].id, "43");
        assert!(FriendsData::parse(json!({})).is_err());
        assert!(FriendsData::parse(
            json!({"linked":true,"me":"Orbit","truncated":false,"requests":[
                {"id":"42","sender":"Other","receiver":"Third","status":"pending"}
            ]})
        )
        .is_err());
        assert!(FriendsData::parse(
            json!({"linked":false,"me":null,"requests":[],"truncated":false})
        )
        .is_ok());
    }
    #[test]
    fn actions_cannot_supply_sender_or_arbitrary_rpc_and_errors_are_safe() {
        assert_eq!(
            Action::Send(" Comet ".into()).payload().unwrap(),
            json!({"p_action":"send","p_target":"Comet","p_id":null})
        );
        assert!(Action::Search("x".into()).payload().is_err());
        assert!(Action::Delete("../42".into()).payload().is_err());
        assert_eq!(
            failure("private server details").to_string(),
            "social:generic"
        );
        assert!(Action::Send("Comet".into()).validate(&json!({})).is_err());
        assert!(PublicPlayer::parse(json!({"accounts":[]})).is_err());
    }
}
