use geph5_misc_rpc::manager_control::{TunnelSettings};
use geph5_broker_protocol::{ExitCategory, ExitConstraint, NetStatus, UserInfo, AccountLevel};
use geph5_misc_rpc::client_control::ConnInfo;

use chrono::{DateTime, Local};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};
use std::collections::{BTreeMap, HashMap};

use crate::RegState;

// supporting functions for RpcRawStates impl
fn current_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn map_exit_category(category: &ExitCategory) -> UiExitCategory {
    match category {
        ExitCategory::Core => UiExitCategory::Core,
        ExitCategory::Streaming => UiExitCategory::Streaming,
    }
}

fn map_load_level(load: f32) -> ServerLoadLevel {
    if load < 0.50 {
        ServerLoadLevel::Low
    } else if load <= 0.80 {
        ServerLoadLevel::Medium
    } else {
        ServerLoadLevel::High
    }
}

fn is_server_enabled(
    allowed_levels: &[AccountLevel],
    account_level: &str,
) -> bool {
    match account_level {
        "Free" => allowed_levels.contains(&AccountLevel::Free),
        "Plus" => {
            allowed_levels.contains(&AccountLevel::Free)
                || allowed_levels.contains(&AccountLevel::Plus)
        }
        _ => false,
    }
}

// fn category_sort_key(category: &UiExitCategory) -> u8 {
//     match category {
//         UiExitCategory::Core => 0,
//         UiExitCategory::Streaming => 1,
//     }
// }

fn map_session_metadata(
    metadata: &serde_json::Value,
) -> (bool, bool) {
    let ads_filter = metadata
        .get("filter")
        .and_then(|filter| filter.get("ads"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let adult_filter = metadata
        .get("filter")
        .and_then(|filter| filter.get("nsfw"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    (ads_filter, adult_filter)
}


// Raw Data model acquired via daemon_rpc
#[derive(Clone)]
pub struct RpcRawStates {
    pub user_info: UserInfo,
    pub conn_info: ConnInfo,
    pub tunnel_settings: TunnelSettings,
    pub net_status: NetStatus,
}

impl Default for RpcRawStates {
    fn default() -> Self {
        Self {
            conn_info: ConnInfo::Disconnected,

            user_info: UserInfo {
                user_id: 0,
                plus_expires_unix: None,
                recurring: false,
                bw_consumption: None,
            },

            tunnel_settings: TunnelSettings { 
                exit_constraint: ExitConstraint::Auto, 
                vpn: true, 
                allow_lan: false,
                allow_direct: false,
                passthrough_china: false,
                session_metadata: Value::Null,
                proxy: None,
            },

            net_status: NetStatus {
                exits: BTreeMap::new(), 
            },
        }
        
    }
}

impl RpcRawStates {
    // Convert RPC UserInfo data into the format for Slint UI consumption
    pub fn to_ui_user_info(&self) -> UiUserInfo {
        let now = current_unix();

        let (account_level, expire_date, remaining_days) =
            match self.user_info.plus_expires_unix {
                Some(expires) if expires > now => {
                    let expire_date = DateTime::from_timestamp(expires as i64, 0)
                        .map(|dt| {
                            dt.with_timezone(&Local)
                                .format("%Y-%m-%d")
                                .to_string()
                        })
                        .unwrap_or_else(|| "N/A".to_string());

                    let remaining_days =
                        ((expires - now) / 86_400).to_string();

                    (
                        "Plus".to_string(),
                        expire_date,
                        remaining_days,
                    )
                }

                _ => (
                    "Free".to_string(),
                    "N/A".to_string(),
                    "N/A".to_string(),
                ),
            };

        let (remaining_usage, remaining_percent, renew_date) =
            match self.user_info.bw_consumption {
                Some(bw) => {
                    let remaining_mb = bw.mb_limit.saturating_sub(bw.mb_used);

                    let percent = if bw.mb_limit > 0 {
                        remaining_mb as f32 / bw.mb_limit as f32
                    } else {
                        0.0
                    };

                    let date = chrono::DateTime::from_timestamp(bw.renew_unix as i64, 0)
                        .map(|dt| {
                            dt.with_timezone(&chrono::Local)
                                .format("%Y-%m-%d")
                                .to_string()
                        })
                        .unwrap_or_else(|| "N/A".to_string());

                    (
                        format!("{} / {} MB", remaining_mb, bw.mb_limit),
                        percent,
                        date,
                    )
                }

                None => (
                    "Unlimited".to_string(),
                    1.0,
                    "N/A".to_string(),
                ),
            };

        let recurring = self.user_info.recurring;

        UiUserInfo {
            account_level,
            expire_date,
            remaining_days,
            recurring,
            remaining_usage,
            remaining_percent,
            renew_date,
        }
    }

    // Convert NetStatus raw data into UiServerEntry/UiServerList model for Slint UI consumpion
    pub fn to_ui_server_sections(
        &self,
        account_level: &str,
    ) -> UiServerSections {
        let mut servers: HashMap<
            (String, String, UiExitCategory),
            (f32, Vec<AccountLevel>),
        > = HashMap::new();

        for (_hostname, (_pk, descriptor, metadata))
            in &self.net_status.exits
        {
            let country = descriptor.country.alpha2().to_string();
            let city = descriptor.city.clone();
            let category = map_exit_category(&metadata.category);

            let key = (
                country,
                city,
                category,
            );

            match servers.get_mut(&key) {
                Some((min_load, _allowed_levels)) => {
                    if descriptor.load < *min_load {
                        *min_load = descriptor.load;
                    }
                }

                None => {
                    servers.insert(
                        key,
                        (
                            descriptor.load,
                            metadata.allowed_levels.clone(),
                        ),
                    );
                }
            }
        }

        let mut core_servers = Vec::new();
        let mut streaming_servers = Vec::new();

        for ((country, city, category), (load, allowed_levels))
            in servers
        {
            let entry = UiServerEntry {
                country,
                city,
                load: format!(
                    "{:.0}%",
                    (load * 100.0).floor()
                ),
                load_level: map_load_level(load),
                enabled: is_server_enabled(
                    &allowed_levels,
                    account_level,
                ),
            };

            match category {
                UiExitCategory::Core => {
                    core_servers.push(entry);
                }

                UiExitCategory::Streaming => {
                    streaming_servers.push(entry);
                }
            }
        }

        let sort_servers = |a: &UiServerEntry, b: &UiServerEntry| {
            (a.country.as_str(), a.city.as_str())
                .cmp(&(b.country.as_str(), b.city.as_str()))
        };

        core_servers.sort_by(sort_servers);
        streaming_servers.sort_by(sort_servers);

        vec![
            UiServerSection {
                category: UiExitCategory::Core,
                title: "Core".to_string(),
                helptext: String::new(),
                servers: core_servers,
            },

            UiServerSection {
                category: UiExitCategory::Streaming,
                title: "Streaming".to_string(),
                helptext: String::new(),
                servers: streaming_servers,
            },
        ]
    }

    // Convert raw ExitConstraint to UI Data model for Slint
    pub fn to_ui_server_selection(&self) -> UiExitSelection {
        match &self.tunnel_settings.exit_constraint {
            ExitConstraint::Auto => {
                UiExitSelection::Auto
            }

            ExitConstraint::CountryCity(country, city) => {
                UiExitSelection::Manual {
                    country: country.alpha2().to_string(),
                    city: city.clone(),
                }
            }

            _ => {
                println!(
                    "Unsupported ExitConstraint for UI server selection: {:?}; \
                     falling back to Auto",
                    self.tunnel_settings.exit_constraint
                );
                UiExitSelection::Auto
            }
        }
    }

    // Convert raw TunnelSetting/ProxySetting to UI data model for Slint
    pub fn to_ui_tunnel_settings(&self) -> UiTunnelSettings {
        let (ads_filter, adult_filter) =
            map_session_metadata(
                &self.tunnel_settings.session_metadata
            );

        let proxy_settings = match &self.tunnel_settings.proxy {
            Some(proxy) => UiProxySettings {
                enabled: true,
                socks5_port: proxy.socks5_port,
                http_port: proxy.http_port,
                listen_all: proxy.listen_all,
                auto_config: proxy.autoconf,
            },

            None => UiProxySettings {
                enabled: false,
                socks5_port: 0,
                http_port: 0,
                listen_all: false,
                auto_config: false,
            },
        };

        UiTunnelSettings {
            allow_direct: self.tunnel_settings.allow_direct,
            ads_filter,
            adult_filter,
            allow_lan: self.tunnel_settings.allow_lan,
            bypass_prc: self.tunnel_settings.passthrough_china,
            global_vpn: self.tunnel_settings.vpn,
            proxy_settings,
        }
    }

    // Convert Raw ConnInfo to Slint UI data model
    pub fn to_ui_conn_info(&self) -> UiConnInfo {
        match &self.conn_info {
            ConnInfo::Disconnected => UiConnInfo::default(),

            ConnInfo::Connecting => UiConnInfo {
                state: UiConnState::Connecting,
                ..Default::default()
            },

            ConnInfo::Connected { sessions } => {
                // 1. Count Exit IPs. Preserve first-seen order for ties.
                let mut exit_counts: HashMap<std::net::IpAddr, usize> = HashMap::new();
                let mut exit_order = Vec::new();

                for session in sessions {
                    let ip = session.exit.c2e_listen.ip();

                    if !exit_counts.contains_key(&ip) {
                        exit_order.push(ip);
                    }
                    *exit_counts.entry(ip).or_insert(0) += 1;
                }

                let exit_ip = exit_order
                    .into_iter()
                    .max_by_key(|ip| exit_counts[ip])
                    .map(|ip| ip.to_string())
                    .unwrap_or_default();

                // 2. Select country/city using the most frequent country.
                let mut country_counts = HashMap::new();
                let mut country_order = Vec::new();

                for session in sessions {
                    let country = session.exit.country;

                    if !country_counts.contains_key(&country) {
                        country_order.push(country);
                    }
                    *country_counts.entry(country).or_insert(0usize) += 1;
                }

                let best_country = country_order
                    .into_iter()
                    .max_by_key(|country| country_counts[country])
                    .unwrap();

                let primary = sessions
                    .iter()
                    .find(|session| session.exit.country == best_country)
                    .unwrap();

                // 3. Group by (Bridge IP, Protocol), preserving first-seen order.
                let mut groups: Vec<UiSessionGroup> = Vec::new();

                for session in sessions {
                    let bridge = session
                        .bridge
                        .map(|addr| addr.to_string())
                        .unwrap_or_else(|| "Direct".to_string());

                    if let Some(group) = groups.iter_mut().find(|group| {
                        group.bridge == bridge && group.protocol == session.protocol
                    }) {
                        group.count += 1;
                    } else {
                        groups.push(UiSessionGroup {
                            bridge,
                            protocol: session.protocol.clone(),
                            count: 1,
                        });
                    }
                }

                UiConnInfo {
                    state: UiConnState::Connected,
                    country: primary.exit.country.alpha2().to_string(),
                    city: primary.exit.city.clone(),
                    exit: exit_ip,
                    sessions: groups,
                }
            }
        }
    }
}

// Data model for Slint UI consumption
#[derive(Clone, Debug, PartialEq)]
pub struct UiUserInfo {
    pub account_level: String,
    pub expire_date: String,
    pub recurring: bool,
    pub remaining_days: String,
    pub remaining_usage: String,
    pub remaining_percent: f32,
    pub renew_date: String,
}

impl Default for UiUserInfo {
    fn default() -> Self {
        Self {
            account_level: String::new(),
            expire_date: String::new(),
            recurring: false,
            remaining_days: String::new(),
            remaining_usage: String::new(),
            remaining_percent: 1.0,
            renew_date: String::new(),
        }
    }
}

#[derive(Clone, Debug, Copy, Eq, Hash, PartialEq)]
pub enum ServerLoadLevel {
    Low,
    Medium,
    High
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum UiExitCategory {
    Core,
    Streaming,
}

// Data model for ServerList Entry items in Slint UI
#[derive(Clone, Eq, Debug, Hash, PartialEq)]
pub struct UiServerEntry {
    // server_id: String,
    // category: UiExitCategory,
    pub country: String,
    pub city: String,
    pub load: String,
    pub load_level: ServerLoadLevel,
    pub enabled: bool
}

#[derive(Clone, Eq, Debug, Hash, PartialEq)]
pub struct UiServerSection {
    pub category: UiExitCategory,
    pub title: String,
    pub helptext: String,
    pub servers: Vec<UiServerEntry>,
}

pub type UiServerSections = Vec<UiServerSection>;


// Data model for selected server in Slint UI - mapping ExitConstraint in RPC raw data
#[derive(Clone, Eq, Debug, Hash, PartialEq)]
pub enum UiExitSelection {
    Auto,
    Manual {
        country: String,
        city: String,
    }
}

// Data model for tunnel setting item states in Slint UI 
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiTunnelSettings {
    // exit_constraint: String,
    pub allow_direct: bool,
    pub ads_filter: bool,
    pub adult_filter: bool,
    pub allow_lan: bool,
    pub bypass_prc: bool,
    pub global_vpn: bool,
    pub proxy_settings: UiProxySettings,
}

impl Default for UiTunnelSettings {
    fn default() -> Self {
        Self {
            allow_direct: false,
            ads_filter: false,
            adult_filter: false,
            allow_lan: true,
            bypass_prc: false,
            global_vpn: true,
            proxy_settings: UiProxySettings::default(),
        }
    }
}

// Date model for proxy setting item states in Slint UI
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiProxySettings {
    pub enabled: bool,
    pub socks5_port: u16,
    pub http_port: u16,
    pub listen_all: bool,
    pub auto_config: bool,
}

impl Default for UiProxySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_config: true,
            listen_all: false,
            socks5_port: 9909,
            http_port: 9910,
        }
    }
}

// Data model of ConnInfo (connection status) for Slint UI
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiConnState {
    Disconnected,
    Connecting,
    Connected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiConnInfo {
    pub state: UiConnState,
    pub country: String,
    pub city: String,
    pub exit: String,
    pub sessions: Vec<UiSessionGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiSessionGroup {
    pub bridge: String,
    pub protocol: String,
    pub count: usize,
}

impl Default for UiConnInfo {
    fn default() -> Self {
        Self {
            state: UiConnState::Disconnected,
            country: String::new(),
            city: String::new(),
            exit: String::new(),
            sessions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiRegistration {
    pub state: RegState,
    pub progress: f32,
    pub secret: String,
    pub login_pending: bool,
    pub login_error_code: String,
    pub reg_error_code: String,
}

impl Default for UiRegistration {
    fn default() -> Self {
        Self {
            state: RegState::Unregistered,
            progress: 0.0,
            secret: String::new(),
            login_pending: false,
            login_error_code: String::new(),
            reg_error_code: String::new(),
        }
    }
}
