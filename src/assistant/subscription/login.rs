use super::{json, post, response, send, tr, Provider, Value};
use crate::store::Store;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine as _};
use ring::{
    rand::SystemRandom,
    signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
};
use sha2::{Digest, Sha256};
use std::{
    net::TcpListener,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    time::timeout,
};
use url::Url;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const GOOGLE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";

fn failed() -> String {
    tr("Login failed").into()
}
fn random() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| failed())?;
    Ok(B64.encode(bytes))
}

pub(super) fn claims(token: &str) -> Option<Value> {
    serde_json::from_slice(&B64.decode(token.split('.').nth(1)?).ok()?).ok()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn proof(key: &[u8], jti: &str, nonce: Option<&str>) -> Result<String, String> {
    let rng = SystemRandom::new();
    let alg = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let pair = EcdsaKeyPair::from_pkcs8(alg, key, &rng).map_err(|_| failed())?;
    let public = pair.public_key().as_ref();
    let header = json!({"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256",
        "x":B64.encode(&public[1..33]),"y":B64.encode(&public[33..])}});
    let mut payload = json!({"jti":jti,"htm":"POST","htu":GOOGLE_TOKEN,"iat":now()});
    if let Some(nonce) = nonce {
        payload["nonce"] = json!(nonce);
    }
    let body = format!(
        "{}.{}",
        B64.encode(header.to_string()),
        B64.encode(payload.to_string())
    );
    let signature = pair.sign(&rng, body.as_bytes()).map_err(|_| failed())?;
    Ok(format!("{body}.{}", B64.encode(signature.as_ref())))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Credential {
    id: Uuid,
    vault: Uuid,
    provider: String,
    client: String,
    secret: String,
    dpop: Vec<u8>,
    access: String,
    refresh: String,
    expires: u64,
}

impl Drop for Credential {
    fn drop(&mut self) {
        self.secret.zeroize();
        self.dpop.zeroize();
        self.access.zeroize();
        self.refresh.zeroize();
    }
}

impl Credential {
    fn update(&mut self, data: &mut Value, field: &str) -> Result<(), String> {
        let Value::String(access) = data[field].take() else {
            return Err(failed());
        };
        if access.trim().is_empty() {
            return Err(failed());
        }
        self.access.zeroize();
        self.access = access;
        if let Value::String(refresh) = data["refresh_token"].take() {
            if !refresh.is_empty() {
                self.refresh.zeroize();
                self.refresh = refresh;
            }
        }
        self.expires = data["expires_in"]
            .as_u64()
            .map(|n| now().saturating_add(n))
            .unwrap_or(u64::MAX);
        Ok(())
    }

    async fn refresh(&mut self, provider: Provider) -> Result<(), String> {
        if self.refresh.is_empty() {
            return Err(failed());
        }
        let mut params = vec![
            ("grant_type", "refresh_token"),
            ("client_id", self.client.as_str()),
            ("refresh_token", self.refresh.as_str()),
        ];
        let req = match provider {
            Provider::Codex => post("https://auth.openai.com/oauth/token", "")?.form(&params),
            Provider::Claude => post("https://api.anthropic.com/v1/oauth/token", "")?
                .header("anthropic-beta", "oauth-2025-04-20")
                .header(
                    "user-agent",
                    "anthropic-sdk-typescript/0.128.0 userOAuthProvider",
                )
                .json(
                    &params
                        .into_iter()
                        .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            Provider::Antigravity | Provider::Ultra => {
                params.push(("client_secret", &self.secret));
                let google = || Ok::<_, String>(post(GOOGLE_TOKEN, "")?.form(&params));
                if provider == Provider::Ultra {
                    let reply = google()?
                        .header("DPoP", proof(&self.dpop, &random()?, None)?)
                        .send()
                        .await
                        .map_err(|_| failed())?;
                    if reply.status().is_success() {
                        return self.update(&mut response(reply).await?, "access_token");
                    }
                    let nonce = reply
                        .headers()
                        .get("dpop-nonce")
                        .and_then(|n| n.to_str().ok())
                        .ok_or_else(failed)?;
                    google()?.header("DPoP", proof(&self.dpop, &random()?, Some(nonce))?)
                } else {
                    google()?
                }
            }
            _ => return Err(failed()),
        };
        self.update(&mut response(send(req).await?).await?, "access_token")
    }
}

static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone)]
pub struct Account {
    file: Store,
    provider: Provider,
    id: Uuid,
}

fn location(
    store: &Store,
    vault: Uuid,
    provider: Provider,
) -> Result<(Store, &'static str), String> {
    let name = super::super::PROVIDERS
        .iter()
        .find(|p| p.1 == provider && provider.subscription())
        .ok_or_else(failed)?
        .2;
    Ok((
        store.at(store
            .path()
            .with_file_name("assistant-accounts")
            .join(vault.to_string())
            .join(format!("{name}.bin"))),
        name,
    ))
}

impl Account {
    pub fn load(store: &Store, vault: Uuid, provider: Provider) -> Result<Option<Self>, String> {
        if !provider.subscription() {
            return Ok(None);
        }
        let (file, name) = location(store, vault, provider)?;
        let Some(data) = file.read_data::<Credential>()? else {
            return Ok(None);
        };
        if data.vault != vault || data.provider != name {
            return Err(failed());
        }
        Ok(Some(Self {
            file,
            provider,
            id: data.id,
        }))
    }

    fn current(&self) -> Result<Credential, String> {
        self.file
            .read_data::<Credential>()?
            .filter(|d| d.id == self.id)
            .ok_or_else(failed)
    }

    pub fn logout(&self) -> Result<(), String> {
        let _guard = WRITES.lock().map_err(|_| failed())?;
        if self
            .file
            .read_data::<Credential>()?
            .is_some_and(|d| d.id == self.id)
        {
            std::fs::remove_file(self.file.path()).map_err(|_| failed())?;
        }
        Ok(())
    }

    pub async fn access(&self) -> Result<Zeroizing<String>, String> {
        let mut data = self.current()?;
        if data.expires <= now() + 60 {
            let _refresh = REFRESH.lock().await;
            data = self.current()?;
            if data.expires <= now() + 60 {
                data.refresh(self.provider).await?;
                let _guard = WRITES.lock().map_err(|_| failed())?;
                self.current()?;
                self.file.save_data(&data)?;
            }
        }
        Ok(Zeroizing::new(std::mem::take(&mut data.access)))
    }
}

pub struct Login {
    provider: Provider,
    listener: Option<TcpListener>,
    client: String,
    redirect: String,
    state: String,
    verifier: Zeroizing<String>,
    nonce: String,
    input: Zeroizing<String>,
}

impl Login {
    pub fn begin(
        provider: Provider,
        input: &str,
    ) -> Result<(Option<String>, Option<Self>), String> {
        let state = random()?;
        let (endpoint, client, scope, ports, path): (_, _, _, &[u16], _) = match provider {
            Provider::Codex=>("https://auth.openai.com/oauth/authorize","app_EMoamEEZ73f0CkXaXp7hrann","openid profile email offline_access",&[1455,1457],"/auth/callback"),
            Provider::Claude=>("https://claude.ai/oauth/authorize","9d1c250a-e61b-44d9-88ed-5944d1962f5e","user:profile user:inference",&[54545,0],"/callback"),
            Provider::Antigravity=>(GOOGLE,"1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com","https://www.googleapis.com/auth/aicode https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs",&[51121],"/oauth-callback"),
            Provider::Ultra=>(GOOGLE,"194450317564-ug6vj2221agtt49200ohh4oec2b3hbkl.apps.googleusercontent.com","openid email profile https://www.googleapis.com/auth/generative-language.peruserquota",&[0],"/oauth2callback"),
            Provider::Devin=>("https://windsurf.com/windsurf/signin","3GUryQ7ldAeKEuD2obYnppsnmj58eP5u","",&[],""),
            _=>return Err(failed())
        };
        let (client, input) = if endpoint == GOOGLE {
            if input.trim().is_empty() {
                return Err(tr("Google OAuth client secret").into());
            }
            input
                .trim()
                .split_once(':')
                .unwrap_or((client, input.trim()))
        } else {
            (client, input.trim())
        };
        let mut url = Url::parse(endpoint).map_err(|_| failed())?;
        url.query_pairs_mut()
            .append_pair("client_id", client)
            .append_pair("state", &state);
        let verifier = Zeroizing::new(random()?);
        let nonce = random()?;
        let mut redirect = String::new();
        let listener = if provider == Provider::Devin {
            if input.is_empty() {
                url.query_pairs_mut().extend_pairs([
                    ("response_type", "token"),
                    ("redirect_uri", "show-auth-token"),
                    ("prompt", "login"),
                ]);
                return Ok((Some(url.into()), None));
            }
            None
        } else {
            let socket = ports
                .iter()
                .find_map(|&p| TcpListener::bind(("127.0.0.1", p)).ok())
                .ok_or_else(failed)?;
            socket.set_nonblocking(true).map_err(|_| failed())?;
            let port = socket.local_addr().map_err(|_| failed())?.port();
            let host = if provider == Provider::Ultra {
                "127.0.0.1"
            } else {
                "localhost"
            };
            redirect = format!("http://{host}:{port}{path}");
            let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
            url.query_pairs_mut().extend_pairs([
                ("response_type", "code"),
                ("scope", scope),
                ("redirect_uri", &redirect),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
            ]);
            match provider {
                Provider::Codex => {
                    url.query_pairs_mut().extend_pairs([
                        ("originator", "codex_cli_rs"),
                        ("id_token_add_organizations", "true"),
                        ("codex_cli_simplified_flow", "true"),
                    ]);
                }
                Provider::Claude => {
                    url.query_pairs_mut().append_pair("code", "true");
                }
                _ => {
                    url.query_pairs_mut()
                        .extend_pairs([("access_type", "offline"), ("prompt", "consent")]);
                    if provider == Provider::Ultra {
                        url.query_pairs_mut().append_pair("nonce", &nonce);
                    }
                }
            }
            Some(socket)
        };
        Ok((
            listener.is_some().then(|| url.into()),
            Some(Self {
                provider,
                listener,
                client: client.into(),
                redirect,
                state,
                verifier,
                nonce,
                input: Zeroizing::new(input.into()),
            }),
        ))
    }

    async fn callback(&mut self) -> Result<String, String> {
        let listener = tokio::net::TcpListener::from_std(self.listener.take().ok_or_else(failed)?)
            .map_err(|_| failed())?;
        let redirect = Url::parse(&self.redirect).map_err(|_| failed())?;
        loop {
            let (mut socket, _) = listener.accept().await.map_err(|_| failed())?;
            let mut line = String::new();
            if !matches!(
                timeout(
                    Duration::from_secs(3),
                    BufReader::new((&mut socket).take(16384)).read_line(&mut line)
                )
                .await,
                Ok(Ok(_))
            ) {
                continue;
            }
            let Some(target) = line
                .strip_prefix("GET ")
                .and_then(|s| s.split_once(' '))
                .map(|(s, _)| s)
            else {
                continue;
            };
            let Ok(url) = redirect.join(target) else {
                continue;
            };
            if url.origin() != redirect.origin() || url.path() != redirect.path() {
                continue;
            }
            let param = |name: &str| {
                url.query_pairs()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.into_owned())
            };
            if param("state").as_ref() != Some(&self.state) {
                continue;
            }
            let reply = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n",
                "Cache-Control: no-store\r\nConnection: close\r\n\r\nReturn to Termian."
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            return param("code").filter(|c| !c.is_empty()).ok_or_else(failed);
        }
    }

    pub async fn finish(mut self, store: &Store, vault: Uuid) -> Result<Account, String> {
        let (file, name) = location(store, vault, self.provider)?;
        let mut dpop = Zeroizing::new(Vec::new());
        let (req, field) = if self.provider == Provider::Devin {
            (post("https://register.windsurf.com/exa.seat_management_pb.SeatManagementService/RegisterUser","")?
                .header("connect-protocol-version","1").json(&json!({"firebase_id_token":self.input.as_str()})),"api_key")
        } else {
            let code = timeout(Duration::from_secs(300), self.callback())
                .await
                .map_err(|_| failed())??;
            let mut params = vec![
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("client_id", &self.client),
                ("redirect_uri", &self.redirect),
                ("code_verifier", &self.verifier),
            ];
            let req = match self.provider {
                Provider::Codex => post("https://auth.openai.com/oauth/token", "")?.form(&params),
                Provider::Claude => {
                    params.push(("state", &self.state));
                    post("https://api.anthropic.com/v1/oauth/token", "")?.json(
                        &params
                            .into_iter()
                            .collect::<std::collections::BTreeMap<_, _>>(),
                    )
                }
                _ => {
                    params.push(("client_secret", &self.input));
                    let mut req = post(GOOGLE_TOKEN, "")?.form(&params);
                    if self.provider == Provider::Ultra {
                        let doc = EcdsaKeyPair::generate_pkcs8(
                            &ECDSA_P256_SHA256_FIXED_SIGNING,
                            &SystemRandom::new(),
                        )
                        .map_err(|_| failed())?;
                        dpop.extend_from_slice(doc.as_ref());
                        req = req.header(
                            "DPoP",
                            proof(&dpop, &B64.encode(Sha256::digest(code.as_bytes())), None)?,
                        )
                    }
                    req
                }
            };
            (req, "access_token")
        };
        let mut data = response(send(req).await?).await?;
        if self.provider == Provider::Ultra {
            let id = data["id_token"]
                .as_str()
                .and_then(claims)
                .ok_or_else(failed)?;
            if !matches!(
                id["iss"].as_str(),
                Some("https://accounts.google.com" | "accounts.google.com")
            ) || id["aud"] != self.client
                || id["nonce"] != self.nonce
                || id["exp"].as_u64().unwrap_or(0) <= now()
                || id["sub"].as_str().is_none_or(str::is_empty)
            {
                return Err(failed());
            }
        }
        let mut credential = Credential {
            id: Uuid::new_v4(),
            vault,
            provider: name.into(),
            client: self.client,
            secret: if matches!(self.provider, Provider::Antigravity | Provider::Ultra) {
                std::mem::take(&mut *self.input)
            } else {
                String::new()
            },
            dpop: std::mem::take(&mut *dpop),
            access: String::new(),
            refresh: String::new(),
            expires: 0,
        };
        credential.update(&mut data, field)?;
        let _guard = WRITES.lock().map_err(|_| failed())?;
        file.save_data(&credential)?;
        Ok(Account {
            file,
            provider: self.provider,
            id: credential.id,
        })
    }
}
