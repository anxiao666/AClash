use serde_yaml::{Mapping, Value};

use crate::airport;
use crate::company::{self, CompanyProfile};
use crate::error::{AppError, AppResult};
use crate::paths;
use crate::settings::AppSettings;

pub fn regenerate(settings: &AppSettings) -> AppResult<()> {
    let proxies = airport::collect_enabled_proxies(settings)?;
    let company = company::load_enabled()?;
    let yaml = build_config(settings, &proxies, company.as_ref())?;
    std::fs::write(paths::config_path()?, yaml)?;
    Ok(())
}

pub fn build_config(
    settings: &AppSettings,
    airport_proxies: &[Value],
    company: Option<&CompanyProfile>,
) -> AppResult<String> {
    let mut root = Mapping::new();

    root.insert(
        Value::from("mixed-port"),
        Value::from(settings.mixed_port as i64),
    );
    if settings.socks_port > 0 {
        root.insert(
            Value::from("socks-port"),
            Value::from(settings.socks_port as i64),
        );
    }
    if settings.http_port > 0 {
        root.insert(Value::from("port"), Value::from(settings.http_port as i64));
    }
    root.insert(Value::from("allow-lan"), Value::from(settings.allow_lan));
    let bind = settings.bind_address.trim();
    if !bind.is_empty() {
        root.insert(Value::from("bind-address"), Value::from(bind));
    } else if settings.allow_lan {
        root.insert(Value::from("bind-address"), Value::from("*"));
    }
    root.insert(Value::from("mode"), Value::from("rule"));
    root.insert(Value::from("log-level"), Value::from("info"));
    root.insert(Value::from("ipv6"), Value::from(settings.ipv6));
    // Match Clash Party: second HEAD RTT only, exclude dial/handshake overhead.
    root.insert(Value::from("unified-delay"), Value::from(true));
    root.insert(Value::from("tcp-concurrent"), Value::from(true));
    root.insert(
        Value::from("external-controller"),
        Value::from(settings.external_controller.clone()),
    );
    root.insert(Value::from("secret"), Value::from(settings.secret.clone()));
    root.insert(Value::from("find-process-mode"), Value::from("strict"));
    root.insert(Value::from("geodata-mode"), Value::from(true));
    root.insert(Value::from("geo-auto-update"), Value::from(true));
    root.insert(Value::from("geo-update-interval"), Value::from(24));

    let mut geox = Mapping::new();
    geox.insert(
        Value::from("geoip"),
        Value::from("https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat"),
    );
    geox.insert(
        Value::from("geosite"),
        Value::from("https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat"),
    );
    geox.insert(
        Value::from("mmdb"),
        Value::from("https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/country.mmdb"),
    );
    root.insert(Value::from("geox-url"), Value::Mapping(geox));

    // Persist selected proxy & Fake-IP mappings across core reloads/restarts (matches Clash Party).
    let mut profile = Mapping::new();
    profile.insert(Value::from("store-selected"), Value::from(true));
    profile.insert(Value::from("store-fake-ip"), Value::from(true));
    root.insert(Value::from("profile"), Value::Mapping(profile));

    // DNS — encrypted DoH + fallback to avoid UDP hijacking while keeping CN fast.
    let doh_cn = vec![
        Value::from("https://dns.alidns.com/dns-query"),
        Value::from("https://doh.pub/dns-query"),
    ];
    let doh_foreign = vec![
        Value::from("https://dns.cloudflare.com/dns-query"),
        Value::from("https://dns.google/dns-query"),
    ];
    let mut dns = Mapping::new();
    dns.insert(Value::from("enable"), Value::from(true));
    dns.insert(Value::from("ipv6"), Value::from(settings.ipv6));
    dns.insert(Value::from("enhanced-mode"), Value::from("fake-ip"));
    dns.insert(Value::from("fake-ip-range"), Value::from("198.18.0.1/16"));
    dns.insert(Value::from("respect-rules"), Value::from(true));
    dns.insert(
        Value::from("default-nameserver"),
        Value::Sequence(vec![Value::from("223.5.5.5"), Value::from("119.29.29.29")]),
    );
    dns.insert(Value::from("nameserver"), Value::Sequence(doh_cn.clone()));
    dns.insert(
        Value::from("proxy-server-nameserver"),
        Value::Sequence(doh_cn.clone()),
    );
    dns.insert(Value::from("fallback"), Value::Sequence(doh_foreign));
    let mut fallback_filter = Mapping::new();
    fallback_filter.insert(Value::from("geoip"), Value::from(true));
    fallback_filter.insert(Value::from("geoip-code"), Value::from("CN"));
    fallback_filter.insert(
        Value::from("ipcidr"),
        Value::Sequence(vec![Value::from("240.0.0.0/4"), Value::from("0.0.0.0/32")]),
    );
    dns.insert(
        Value::from("fallback-filter"),
        Value::Mapping(fallback_filter),
    );

    let mut fake_ip_filter = vec![
        Value::from("geosite:connectivity-check"),
        Value::from("*.lan"),
        Value::from("*.local"),
        Value::from("*.localdomain"),
        Value::from("+.pool.ntp.org"),
        Value::from("time.*.com"),
        Value::from("time.*.gov"),
        Value::from("ntp.*.com"),
        Value::from("*.msftconnecttest.com"),
        Value::from("*.msftncsi.com"),
    ];

    let mut policy = Mapping::new();
    policy.insert(
        Value::from("geosite:cn,private"),
        Value::Sequence(doh_cn),
    );
    if let Some(c) = company {
        // Resolve the WireGuard endpoint with public DNS. Putting the company
        // suffix on the internal resolver deadlocks: the endpoint is under that
        // suffix, and the internal DNS is only reachable through the tunnel.
        // Company hostnames stay on fake-ip and are resolved inside WireGuard.
        let server = c.server.trim();
        if !server.is_empty() && server.parse::<std::net::IpAddr>().is_err() {
            fake_ip_filter.insert(0, Value::from(server));
            policy.insert(Value::from(server), Value::from("223.5.5.5"));
        }
    }
    dns.insert(Value::from("nameserver-policy"), Value::Mapping(policy));
    dns.insert(
        Value::from("fake-ip-filter"),
        Value::Sequence(fake_ip_filter),
    );
    root.insert(Value::from("dns"), Value::Mapping(dns));

    // TUN
    let mut tun = Mapping::new();
    tun.insert(Value::from("enable"), Value::from(settings.tun_enabled));
    tun.insert(Value::from("stack"), Value::from("mixed"));
    tun.insert(Value::from("auto-route"), Value::from(true));
    tun.insert(Value::from("auto-detect-interface"), Value::from(true));
    tun.insert(
        Value::from("dns-hijack"),
        Value::Sequence(vec![Value::from("any:53")]),
    );
    if let Some(c) = company {
        if !c.conflict_ips.is_empty() {
            let mut routes = vec![Value::from("0.0.0.0/1"), Value::from("128.0.0.0/1")];
            if settings.ipv6 {
                routes.push(Value::from("::/1"));
                routes.push(Value::from("8000::/1"));
            }
            routes.extend(c.conflict_ips.iter().cloned().map(Value::from));
            tun.insert(Value::from("route-address"), Value::Sequence(routes));
        }
    }
    root.insert(Value::from("tun"), Value::Mapping(tun));

    // sniff
    let mut sniff = Mapping::new();
    sniff.insert(Value::from("enable"), Value::from(true));
    sniff.insert(Value::from("force-dns-mapping"), Value::from(true));
    sniff.insert(Value::from("override-destination"), Value::from(false));
    let mut sniff_protocols = Mapping::new();
    sniff_protocols.insert(
        Value::from("TLS"),
        Value::Mapping({
            let mut m = Mapping::new();
            m.insert(
                Value::from("ports"),
                Value::Sequence(vec![Value::from(443), Value::from(8443)]),
            );
            m
        }),
    );
    sniff_protocols.insert(
        Value::from("HTTP"),
        Value::Mapping({
            let mut m = Mapping::new();
            m.insert(
                Value::from("ports"),
                Value::Sequence(vec![Value::from(80), Value::from(8080), Value::from(8880)]),
            );
            m
        }),
    );
    sniff.insert(Value::from("sniff"), Value::Mapping(sniff_protocols));
    root.insert(Value::from("sniffer"), Value::Mapping(sniff));

    // proxies
    let mut proxies: Vec<Value> = airport_proxies
        .iter()
        .filter(|p| {
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
            !airport::is_junk_node(name)
        })
        .cloned()
        .collect();
    if let Some(c) = company {
        proxies.retain(|p| p.get("name").and_then(|v| v.as_str()) != Some(c.name.as_str()));
        proxies.push(wireguard_proxy_value(c));
    }
    root.insert(Value::from("proxies"), Value::Sequence(proxies.clone()));

    let names: Vec<String> = proxies
        .iter()
        .filter_map(|p| {
            p.get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .filter(|n| company.map(|c| n != &c.name).unwrap_or(true))
        .filter(|n| !airport::is_junk_node(n))
        .collect();

    let selected = settings
        .selected_proxy
        .clone()
        .filter(|n| names.iter().any(|x| x == n))
        .or_else(|| names.first().cloned());

    let exclude = company
        .map(|c| company::exclude_node_regex(&c.name))
        .unwrap_or_else(|| company::exclude_node_regex("公司VPN"));

    let mut proxy_group = Mapping::new();
    proxy_group.insert(Value::from("name"), Value::from("PROXY"));
    proxy_group.insert(Value::from("type"), Value::from("select"));
    proxy_group.insert(Value::from("exclude-filter"), Value::from(exclude));
    let mut proxy_group_proxies: Vec<Value> = if names.is_empty() {
        vec![Value::from("DIRECT")]
    } else {
        names.iter().cloned().map(Value::from).collect()
    };
    if let Some(sel) = selected {
        if let Some(pos) = proxy_group_proxies
            .iter()
            .position(|v| v.as_str() == Some(sel.as_str()))
        {
            let item = proxy_group_proxies.remove(pos);
            proxy_group_proxies.insert(0, item);
        }
    }
    proxy_group.insert(Value::from("proxies"), Value::Sequence(proxy_group_proxies));

    // Party-like selectable policies: 公司 / 国内 / 国外 / Final
    let mut groups = vec![Value::Mapping(proxy_group)];
    if let Some(c) = company {
        let members = vec![c.name.clone(), "DIRECT".into(), "PROXY".into()];
        let selected = if settings.policy_company.trim().is_empty()
            || !members.iter().any(|m| m == &settings.policy_company)
        {
            c.name.as_str()
        } else {
            settings.policy_company.as_str()
        };
        groups.push(Value::Mapping(policy_select_group_owned(
            crate::settings::POLICY_COMPANY,
            selected,
            &members,
        )));
    }
    groups.push(Value::Mapping(policy_select_group(
        crate::settings::POLICY_DOMESTIC,
        &settings.policy_domestic,
        &["DIRECT", "PROXY"],
    )));
    groups.push(Value::Mapping(policy_select_group(
        crate::settings::POLICY_FOREIGN,
        &settings.policy_foreign,
        &["PROXY", "DIRECT"],
    )));
    groups.push(Value::Mapping(policy_select_group(
        crate::settings::POLICY_FINAL,
        &settings.policy_final,
        &["PROXY", "DIRECT"],
    )));
    root.insert(Value::from("proxy-groups"), Value::Sequence(groups));

    // Valid outbound targets in this generated config (prevents stale custom rules
    // referencing removed nodes or disabled company VPN from breaking mihomo).
    let mut valid_targets: std::collections::HashSet<String> = [
        "DIRECT",
        "REJECT",
        "PROXY",
        crate::settings::POLICY_DOMESTIC,
        crate::settings::POLICY_FOREIGN,
        crate::settings::POLICY_FINAL,
    ]
    .into_iter()
    .map(String::from)
    .collect();
    for name in &names {
        valid_targets.insert(name.clone());
    }
    if let Some(c) = company {
        valid_targets.insert(crate::settings::POLICY_COMPANY.into());
        valid_targets.insert(c.name.clone());
    }

    // rules — user custom first, then domain/geosite matches (zero extra DNS),
    // then resolving company & LAN IP-CIDRs so domains resolving into corporate
    // or LAN subnets match automatically, then IP-direct apps, GeoIP, Final.
    let mut rules: Vec<Value> = Vec::new();
    for rule in &settings.custom_rules {
        if !valid_targets.contains(rule.target.trim()) {
            continue;
        }
        if let Some(line) = rule.to_clash_line() {
            rules.push(Value::from(line));
        }
    }
    if let Some(c) = company {
        let company_policy = crate::settings::POLICY_COMPANY;
        let ep_server = c.server.trim();
        if !ep_server.is_empty() {
            if let Ok(ip) = ep_server.parse::<std::net::IpAddr>() {
                match ip {
                    std::net::IpAddr::V4(_) => {
                        rules.push(Value::from(format!("IP-CIDR,{ip}/32,DIRECT,no-resolve")));
                    }
                    std::net::IpAddr::V6(_) => {
                        rules.push(Value::from(format!("IP-CIDR6,{ip}/128,DIRECT,no-resolve")));
                    }
                }
            } else {
                rules.push(Value::from(format!("DOMAIN,{ep_server},DIRECT")));
            }
        }
        if !c.domain.trim().is_empty() {
            rules.push(Value::from(format!(
                "DOMAIN-SUFFIX,{},{}",
                c.domain.trim(),
                company_policy
            )));
        }
        for d in &c.custom_company {
            if !d.trim().is_empty() {
                rules.push(Value::from(format!(
                    "DOMAIN-SUFFIX,{},{}",
                    d.trim(),
                    company_policy
                )));
            }
        }
        let dns_ip = c.dns.trim();
        if !dns_ip.is_empty() {
            if let Ok(ip) = dns_ip.parse::<std::net::IpAddr>() {
                // Only force private/CGNAT/ULA corporate DNS IPs through the company tunnel;
                // public DNS (e.g. 223.5.5.5 / 8.8.8.8) must not be hijacked into WG.
                if is_private_dns_ip(ip) {
                    let dns_rule = match ip {
                        std::net::IpAddr::V4(_) => {
                            format!("IP-CIDR,{ip}/32,{company_policy},no-resolve")
                        }
                        std::net::IpAddr::V6(_) => {
                            format!("IP-CIDR6,{ip}/128,{company_policy},no-resolve")
                        }
                    };
                    if !rules.iter().any(|r| r.as_str() == Some(dns_rule.as_str())) {
                        rules.push(Value::from(dns_rule));
                    }
                }
            }
        }
        for d in &c.custom_direct {
            if !d.trim().is_empty() {
                rules.push(Value::from(format!(
                    "DOMAIN-SUFFIX,{},{}",
                    d.trim(),
                    crate::settings::POLICY_DOMESTIC
                )));
            }
        }
        for d in &c.custom_proxy {
            if !d.trim().is_empty() {
                rules.push(Value::from(format!(
                    "DOMAIN-SUFFIX,{},{}",
                    d.trim(),
                    crate::settings::POLICY_FOREIGN
                )));
            }
        }
    }

    // Force IP echo hosts through PROXY so home "代理出口" tracks the selected node.
    for host in [
        "ipify.org",
        "ip.sb",
        "ifconfig.me",
        "ipinfo.io",
        "icanhazip.com",
    ] {
        rules.push(Value::from(format!("DOMAIN-SUFFIX,{host},PROXY")));
    }
    rules.push(Value::from("AND,((DST-PORT,443),(NETWORK,UDP)),REJECT"));
    rules.push(Value::from("GEOSITE,private,DIRECT"));
    rules.push(Value::from(format!(
        "GEOSITE,telegram,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "GEOSITE,discord,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "GEOSITE,cn,{}",
        crate::settings::POLICY_DOMESTIC
    )));
    rules.push(Value::from(format!(
        "GEOSITE,geolocation-!cn,{}",
        crate::settings::POLICY_FOREIGN
    )));

    // Resolving IP-CIDR rules sit after domain/geosite rules so known CN/foreign
    // sites do not pay extra DNS lookups, while unknown domains resolving into
    // corporate or LAN CIDRs (e.g. *.servision.io -> 192.168.1.x) still route
    // through the right outbound instead of falling through to Final.
    if let Some(c) = company {
        let company_policy = crate::settings::POLICY_COMPANY;
        for cidr in &c.cidrs {
            let cidr = cidr.trim();
            if cidr.is_empty() || company::is_default_route_cidr(cidr) {
                continue;
            }
            let rule = if cidr.contains(':') {
                format!("IP-CIDR6,{cidr},{company_policy}")
            } else {
                format!("IP-CIDR,{cidr},{company_policy}")
            };
            if !rules.iter().any(|r| r.as_str() == Some(rule.as_str())) {
                rules.push(Value::from(rule));
            }
        }
    }

    // Avoid GEOIP,private: it can swallow fake-ip (198.18.0.0/16) and force DIRECT.
    if settings.lan_direct {
        for cidr in [
            "10.0.0.0/8",
            "127.0.0.0/8",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.168.0.0/16",
        ] {
            rules.push(Value::from(format!("IP-CIDR,{cidr},DIRECT")));
        }
        for cidr in ["0.0.0.0/8", "224.0.0.0/4", "240.0.0.0/4"] {
            rules.push(Value::from(format!("IP-CIDR,{cidr},DIRECT,no-resolve")));
        }
    }

    // IP-direct apps: keep explicit bypass after company/LAN CIDRs so Final can stay DIRECT
    // without hijacking loopback/LAN traffic (e.g. Discord local RPC).
    rules.push(Value::from(format!(
        "PROCESS-NAME,Telegram.exe,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "PROCESS-NAME,Telegram,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "PROCESS-NAME,Discord.exe,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "PROCESS-NAME,Discord,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "PROCESS-NAME,DiscordPTB.exe,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "PROCESS-NAME,DiscordCanary.exe,{}",
        crate::settings::POLICY_FOREIGN
    )));
    rules.push(Value::from(format!(
        "GEOIP,CN,{}",
        crate::settings::POLICY_DOMESTIC
    )));
    rules.push(Value::from(format!(
        "MATCH,{}",
        crate::settings::POLICY_FINAL
    )));
    root.insert(Value::from("rules"), Value::Sequence(rules));

    let doc = Value::Mapping(root);
    let mut out = String::from("# Generated by AClash. Do not edit manually.\n");
    out.push_str(&serde_yaml::to_string(&doc).map_err(AppError::from)?);
    Ok(out)
}

fn is_private_dns_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || (a == 100 && (64..=127).contains(&b))
        }
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

fn policy_select_group(name: &str, selected: &str, order: &[&str]) -> Mapping {
    let owned: Vec<String> = order.iter().map(|s| (*s).to_string()).collect();
    let want = AppSettings::normalize_policy_selection(selected, order[0]);
    policy_select_group_owned(name, &want, &owned)
}

fn policy_select_group_owned(name: &str, selected: &str, order: &[String]) -> Mapping {
    let mut group = Mapping::new();
    group.insert(Value::from("name"), Value::from(name));
    group.insert(Value::from("type"), Value::from("select"));
    let mut members: Vec<Value> = order.iter().cloned().map(Value::from).collect();
    let fallback = order.first().map(|s| s.as_str()).unwrap_or("DIRECT");
    let want = if order.iter().any(|m| m == selected) {
        selected
    } else {
        fallback
    };
    if let Some(pos) = members.iter().position(|v| v.as_str() == Some(want)) {
        let item = members.remove(pos);
        members.insert(0, item);
    }
    group.insert(Value::from("proxies"), Value::Sequence(members));
    group
}

fn wireguard_proxy_value(c: &CompanyProfile) -> Value {
    let mut map = Mapping::new();
    map.insert(Value::from("name"), Value::from(c.name.clone()));
    map.insert(Value::from("type"), Value::from("wireguard"));
    map.insert(Value::from("server"), Value::from(c.server.clone()));
    map.insert(Value::from("port"), Value::from(c.port as i64));
    map.insert(Value::from("ip"), Value::from(c.client_ip.clone()));
    map.insert(
        Value::from("private-key"),
        Value::from(c.private_key.clone()),
    );
    map.insert(Value::from("public-key"), Value::from(c.public_key.clone()));
    if let Some(psk) = &c.pre_shared_key {
        map.insert(Value::from("pre-shared-key"), Value::from(psk.clone()));
    }
    if let Some(mtu) = c.mtu {
        map.insert(Value::from("mtu"), Value::from(mtu as i64));
    }
    map.insert(Value::from("udp"), Value::from(true));
    if let Some(keepalive) = c.persistent_keepalive {
        map.insert(
            Value::from("persistent-keepalive"),
            Value::from(keepalive as i64),
        );
    }
    if !c.dns.trim().is_empty() {
        map.insert(Value::from("remote-dns-resolve"), Value::from(true));
        map.insert(
            Value::from("dns"),
            Value::Sequence(vec![Value::from(c.dns.trim().to_string())]),
        );
    }
    let allowed_ips = if c.allowed_ips.is_empty() {
        &c.cidrs
    } else {
        &c.allowed_ips
    };
    if !allowed_ips.is_empty() {
        map.insert(
            Value::from("allowed-ips"),
            Value::Sequence(allowed_ips.iter().cloned().map(Value::from).collect()),
        );
    }
    Value::Mapping(map)
}

#[cfg(test)]
mod tests {
    use super::build_config;
    use crate::company;
    use crate::settings::{AppSettings, CustomRule};

    #[test]
    fn skips_invalid_custom_rule_targets_and_handles_company_edge_cases() {
        let mut settings = AppSettings::default();
        settings.lan_direct = false;
        settings.custom_rules.push(CustomRule {
            id: "1".into(),
            rule_type: "DOMAIN-SUFFIX".into(),
            payload: "corp.local".into(),
            target: "公司".into(),
            enabled: true,
        });
        settings.custom_rules.push(CustomRule {
            id: "2".into(),
            rule_type: "DOMAIN-SUFFIX".into(),
            payload: "example.com".into(),
            target: "PROXY".into(),
            enabled: true,
        });

        // Without company VPN, rule targeting "公司" must be skipped.
        let yaml_no_company = build_config(&settings, &[], None).expect("config without company");
        assert!(!yaml_no_company.contains("corp.local"));
        assert!(yaml_no_company.contains("DOMAIN-SUFFIX,example.com,PROXY"));
        assert!(!yaml_no_company.contains("IP-CIDR,192.168.0.0/16,DIRECT"));

        // With company VPN having IP endpoint, empty DNS, and 0.0.0.0/0 in cidrs.
        let mut prof = company::default_profile();
        prof.enabled = true;
        prof.private_key = "priv".into();
        prof.public_key = "pub".into();
        prof.client_ip = "10.20.0.2".into();
        prof.server = "203.0.113.10".into();
        prof.port = 51820;
        prof.dns = String::new();
        prof.cidrs = vec!["0.0.0.0/0".into(), "10.30.0.0/24".into()];
        prof.allowed_ips = vec!["0.0.0.0/0".into()];

        let yaml_with_company =
            build_config(&settings, &[], Some(&prof)).expect("config with company");
        assert!(yaml_with_company.contains("IP-CIDR,203.0.113.10/32,DIRECT,no-resolve"));
        assert!(!yaml_with_company.contains("DOMAIN,203.0.113.10,DIRECT"));
        assert!(!yaml_with_company.contains("IP-CIDR,0.0.0.0/0,公司"));
        // Company CIDRs must resolve domains (no `,no-resolve`) and sit after geosite
        // rules and before GEOIP,CN so domains pointing to corporate subnets match.
        assert!(yaml_with_company.contains("IP-CIDR,10.30.0.0/24,公司"));
        assert!(!yaml_with_company.contains("IP-CIDR,10.30.0.0/24,公司,no-resolve"));
        let pos_cn = yaml_with_company.find("GEOSITE,cn,国内").unwrap();
        let pos_foreign = yaml_with_company.find("GEOSITE,geolocation-!cn,国外").unwrap();
        let pos_cidr = yaml_with_company.find("IP-CIDR,10.30.0.0/24,公司").unwrap();
        let pos_geoip = yaml_with_company.find("GEOIP,CN,国内").unwrap();
        assert!(pos_cn < pos_foreign && pos_foreign < pos_cidr && pos_cidr < pos_geoip);
        assert!(!yaml_with_company.contains("remote-dns-resolve"));
        assert!(yaml_with_company.contains("DOMAIN-SUFFIX,corp.local,公司"));

        // With lan_direct enabled, company CIDRs must take precedence over resolving LAN CIDRs.
        settings.lan_direct = true;
        let yaml_lan = build_config(&settings, &[], Some(&prof)).expect("config with lan_direct");
        let pos_company_cidr = yaml_lan.find("IP-CIDR,10.30.0.0/24,公司").unwrap();
        let pos_lan_cidr = yaml_lan.find("IP-CIDR,192.168.0.0/16,DIRECT").unwrap();
        let pos_discord_proc = yaml_lan.find("PROCESS-NAME,Discord.exe,国外").unwrap();
        assert!(!yaml_lan.contains("IP-CIDR,192.168.0.0/16,DIRECT,no-resolve"));
        assert!(pos_company_cidr < pos_lan_cidr && pos_lan_cidr < pos_discord_proc);

        // Public DNS must NOT be hijacked into company tunnel; private DNS should be routed to company.
        prof.dns = "223.5.5.5".into();
        let yaml_pub_dns = build_config(&settings, &[], Some(&prof)).expect("public dns config");
        assert!(!yaml_pub_dns.contains("IP-CIDR,223.5.5.5/32,公司"));

        prof.dns = "10.20.0.53".into();
        let yaml_priv_dns = build_config(&settings, &[], Some(&prof)).expect("private dns config");
        assert!(yaml_priv_dns.contains("IP-CIDR,10.20.0.53/32,公司,no-resolve"));
    }
}
