import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import "./App.css";
import { flagSrcForCode, regionCodeForNodeName } from "./regionFlag";
import {
  addAirportFile,
  addAirportUrl,
  clearCompanyWg,
  clearLogs,
  closeConnection,
  closeConnections,
  ConnectionItem,
  getAutostart,
  getConnections,
  getProxyGroup,
  getSettings,
  getStatus,
  getOutboundIp,
  getPolicyGroups,
  getRules,
  IpItem,
  listAirportNodes,
  enableCompanyFromFile,
  openDataDir,
  setCompanyEnabled,
  PolicyGroupsPayload,
  ProxyGroup,
  quitApp,
  relaunchAsAdmin,
  readLogs,
  removeAirport,
  removeCustomRule,
  renameAirport,
  restartCore,
  RuleListItem,
  saveSettings,
  selectProxyNode,
  setAutostart,
  setCustomRuleEnabled,
  setPolicyGroup,
  setProxyEnabled,
  setProxyMode,
  addCustomRule,
  AppSettings,
  SettingsPayload,
  StatusPayload,
  testProxyDelay,
  testProxyDelays,
  updateAirport,
} from "./api";

function formatMemory(n?: number | null) {
  if (!n || n <= 0) return "-";
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

function shortIp(value: string) {
  const v = (value || "").trim();
  if (!v || v === "—" || v === "-") return "—";
  if (v.length <= 16) return v;
  return `${v.slice(0, 8)}…${v.slice(-6)}`;
}

function ipChipLabel(label: string) {
  return label.replace(/\s*IP$/, "").replace(/出口$/, "") || label;
}

function RefreshIcon() {
  return (
    <svg className="refresh-icon" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path
        d="M20 12a8 8 0 1 1-2.34-5.66"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
      />
      <path
        d="M20 5v5h-5"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function TrashIcon() {
  return (
    <svg className="trash-icon" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path
        d="M4 7h16"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
      />
      <path
        d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M6.5 7l.8 12a1.5 1.5 0 0 0 1.5 1.4h6.4a1.5 1.5 0 0 0 1.5-1.4l.8-12"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M10 11v6M14 11v6"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
      />
    </svg>
  );
}

type Tab = "home" | "nodes" | "logs" | "settings" | "kernel" | "rules";

function controllerPort(ctrl: string | undefined | null) {
  const raw = (ctrl || "127.0.0.1:9090").trim();
  const part = raw.includes(":") ? raw.split(":").pop() : raw;
  const n = Number(part);
  return Number.isFinite(n) && n > 0 && n < 65536 ? n : 9090;
}

function randomPort() {
  return 10000 + Math.floor(Math.random() * 50000);
}

function portText(n: number) {
  return n > 0 ? String(n) : "";
}

/** Keep empty while editing; reject non-digits so the field can be cleared. */
function onPortTyping(raw: string) {
  if (raw === "") return "";
  if (!/^\d{1,5}$/.test(raw)) return null;
  return raw;
}

function parsePortInput(raw: string, label: string) {
  const t = raw.trim();
  if (!t) throw new Error(`${label}不能为空`);
  const n = Number(t);
  if (!Number.isInteger(n) || n < 1 || n > 65535) {
    throw new Error(`${label}需在 1–65535 之间`);
  }
  return n;
}

function newSecret() {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

type LogEntry = {
  id: string;
  level: string;
  time: string;
  body: string;
};

function formatBytes(n = 0) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n < 1024 * 1024 * 1024 * 1024) return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
  return `${(n / 1024 / 1024 / 1024 / 1024).toFixed(2)} TB`;
}

function formatRate(n = 0) {
  if (n < 1024) return `${n.toFixed(0)} B/s`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB/s`;
  return `${(n / 1024 / 1024).toFixed(2)} MB/s`;
}

function formatDuration(start?: string) {
  if (!start) return "—";
  const ts = Date.parse(start);
  if (Number.isNaN(ts)) return "—";
  const secs = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ${secs % 60}s`;
  const hours = Math.floor(mins / 60);
  return `${hours}h ${mins % 60}m`;
}

function connectionTarget(conn: ConnectionItem) {
  const host = conn.metadata?.host?.trim() || conn.metadata?.destinationIP?.trim() || "—";
  const port = conn.metadata?.destinationPort?.trim();
  return port ? `${host}:${port}` : host;
}

function connectionChain(conn: ConnectionItem) {
  if (!conn.chains?.length) return "—";
  return [...conn.chains].reverse().join(" → ");
}

function connectionRule(conn: ConnectionItem) {
  const rule = conn.rule?.trim() || "";
  const payload = conn.rulePayload?.trim() || "";
  if (!rule) return "";
  return payload ? `${rule}(${payload})` : rule;
}

function formatExpire(expire: number | null | undefined) {
  if (!expire) return "-";
  const d = new Date(expire * 1000);
  if (Number.isNaN(d.getTime())) return "-";
  return d.toISOString().slice(0, 10);
}

function errMessage(e: unknown) {
  if (typeof e === "string") return e;
  if (e && typeof e === "object" && "message" in e) {
    return String((e as { message: unknown }).message);
  }
  return String(e);
}

function formatLogTime(raw: string) {
  if (!raw) return "";
  const d = new Date(raw.includes("T") ? raw : raw.replace(" ", "T"));
  if (Number.isNaN(d.getTime())) return raw;
  return d.toLocaleString();
}

function parseLogLines(raw: string): LogEntry[] {
  const lines = raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean)
    .slice(-200);
  const seen = new Map<string, number>();
  const entries = lines.map((line) => {
    let level = "INFO";
    let time = "";
    let body = line;

    const kvLevel = line.match(/\blevel=([a-zA-Z]+)\b/);
    const kvTime = line.match(/\btime="([^"]+)"/);
    const kvMsg = line.match(/\bmsg="((?:\\.|[^"\\])*)"/);
    if (kvLevel || kvTime || kvMsg) {
      level = (kvLevel?.[1] || "info").toUpperCase();
      if (level === "WARNING") level = "WARN";
      time = formatLogTime(kvTime?.[1] || "");
      body = kvMsg ? kvMsg[1].replace(/\\"/g, '"').replace(/\\n/g, "\n") : line;
    } else {
      const levelMatch = line.match(/\b(FATAL|ERROR|WARN|WARNING|INFO|DEBUG|TRACE)\b/i);
      const timeMatch = line.match(
        /(\d{4}[-\/]\d{2}[-\/]\d{2}[ T]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?)/,
      );
      level = (levelMatch?.[1] || "INFO").toUpperCase();
      if (level === "WARNING") level = "WARN";
      time = formatLogTime(timeMatch?.[1] || "");
      body = line
        .replace(/\btime="[^"]*"\s*/g, "")
        .replace(/\blevel=[a-zA-Z]+\s*/g, "")
        .replace(/\bmsg="/, "")
        .replace(/"\s*$/, "")
        .replace(/^\[[^\]]*]\s*/, "")
        .replace(/^(FATAL|ERROR|WARN|WARNING|INFO|DEBUG|TRACE)\s*/i, "")
        .replace(
          /^\d{4}[-\/]\d{2}[-\/]\d{2}[ T]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?\s*/,
          "",
        )
        .trim();
      if (!body) body = line;
    }

    const occ = (seen.get(line) ?? 0) + 1;
    seen.set(line, occ);
    return {
      id: `${occ}:${line}`,
      level,
      time,
      body,
    };
  });
  return entries.reverse();
}

function NodeFlag({ name }: { name: string }) {
  const code = regionCodeForNodeName(name);
  const src = flagSrcForCode(code);
  if (!src) return null;
  return (
    <img
      className="node-flag"
      src={src}
      alt=""
      width={18}
      height={13}
      onError={(e) => {
        (e.currentTarget as HTMLImageElement).style.display = "none";
      }}
    />
  );
}

function HeroNodeBadge({ name }: { name: string }) {
  const code = regionCodeForNodeName(name);
  const src = flagSrcForCode(code);
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const showFlag = Boolean(src) && failedSrc !== src;
  return (
    <div className="node-hero-badge">
      {showFlag ? (
        <img
          className="node-hero-flag"
          src={src}
          alt={code.toUpperCase()}
          width={22}
          height={15}
          onError={() => setFailedSrc(src)}
        />
      ) : (
        code.toUpperCase() || (name === "DIRECT" ? "DIR" : "PX")
      )}
    </div>
  );
}

function PowerIcon() {
  return (
    <svg
      className="power-icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      aria-hidden="true"
    >
      <path d="M12 3v8" />
      <path d="M6.3 6.8a8 8 0 1 0 11.4 0" />
    </svg>
  );
}

function LogoMark() {
  return (
    <div className="logo-mark" aria-hidden="true">
      <svg viewBox="0 0 64 64" fill="none">
        <path
          d="M32 9 C21 22 14 36 13 50 C22 46 28 34 32 23 Z"
          fill="#34d399"
        />
        <path
          d="M32 9 C43 22 50 36 51 50 C42 50 37 45 34 35 L32 23 Z"
          fill="#059669"
        />
        <path
          d="M15 51 C24 39 36 33 49 37 C38 38 28 45 22 52 Z"
          fill="#6ee7b7"
        />
      </svg>
    </div>
  );
}

function TabIcon({ id }: { id: "home" | "nodes" | "rules" | "logs" | "settings" }) {
  switch (id) {
    case "home":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinejoin="round" aria-hidden="true">
          <path d="M4 11l8-6 8 6v8a1 1 0 0 1-1 1h-4v-6H9v6H5a1 1 0 0 1-1-1z" />
        </svg>
      );
    case "nodes":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
          <circle cx="12" cy="12" r="8" />
          <path d="M4 12h16M12 4c2.6 2.6 2.6 13.4 0 16" />
        </svg>
      );
    case "rules":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" aria-hidden="true">
          <path d="M4 18h5l6-12h5M4 6h5l2 4M15 18h5" />
        </svg>
      );
    case "logs":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" aria-hidden="true">
          <path d="M6 7h12M6 12h12M6 17h8" />
        </svg>
      );
    case "settings":
      return (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" aria-hidden="true">
          <path d="M5 7h14M5 17h14" />
          <circle cx="9" cy="7" r="2" fill="var(--panel)" />
          <circle cx="15" cy="17" r="2" fill="var(--panel)" />
        </svg>
      );
  }
}

function App() {
  const [tab, setTab] = useState<Tab>("home");
  const [status, setStatus] = useState<StatusPayload | null>(null);
  const [settingsPayload, setSettingsPayload] = useState<SettingsPayload | null>(null);
  const [proxyGroup, setProxyGroup] = useState<ProxyGroup | null>(null);
  const [delays, setDelays] = useState<Record<string, number | "bad">>({});
  const [airportNodes, setAirportNodes] = useState<Record<string, string[]>>({});
  const [proxyExpanded, setProxyExpanded] = useState<Record<string, boolean>>({});
  const [airportUrl, setAirportUrl] = useState("");
  const [importModalOpen, setImportModalOpen] = useState(false);
  const [manageAirport, setManageAirport] = useState<{
    id: string;
    name: string;
    url: string;
  } | null>(null);
  const [companyModalOpen, setCompanyModalOpen] = useState(false);
  const [renameModal, setRenameModal] = useState<{ id: string; name: string } | null>(
    null,
  );
  const [renameValue, setRenameValue] = useState("");
  const [ruleItems, setRuleItems] = useState<RuleListItem[]>([]);
  const [ruleTargets, setRuleTargets] = useState<string[]>(["DIRECT", "PROXY", "REJECT"]);
  const [ruleFilter, setRuleFilter] = useState("");
  const [ruleModalOpen, setRuleModalOpen] = useState(false);
  const [showInternalRules, setShowInternalRules] = useState(false);
  const [policyGroups, setPolicyGroups] = useState<PolicyGroupsPayload | null>(null);
  const [ruleDraft, setRuleDraft] = useState({
    ruleType: "DOMAIN-SUFFIX",
    payload: "",
    target: "PROXY",
  });
  const [logsView, setLogsView] = useState<"logs" | "connections">("logs");
  const [logFilter, setLogFilter] = useState("");
  const [logLevel, setLogLevel] = useState("ALL");
  const [logEntries, setLogEntries] = useState<LogEntry[]>([]);
  const [connections, setConnections] = useState<ConnectionItem[]>([]);
  const [connFilter, setConnFilter] = useState("");
  const [connSort, setConnSort] = useState<"recent" | "traffic">("recent");
  const [closingConnId, setClosingConnId] = useState<string | null>(null);
  const [autostart, setAutostartState] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [upRate, setUpRate] = useState(0);
  const [downRate, setDownRate] = useState(0);
  const [nodeTesting, setNodeTesting] = useState(false);
  const [ipItems, setIpItems] = useState<IpItem[]>([]);
  const [ipLoading, setIpLoading] = useState(false);
  const [ipModalOpen, setIpModalOpen] = useState(false);
  const [kernelDraft, setKernelDraft] = useState({
    mixedPort: "7890",
    socksPort: "",
    socksOn: false,
    httpPort: "",
    httpOn: false,
    controllerPort: "9090",
    secret: "",
    bindAddress: "",
    allowLan: false,
    ipv6: false,
  });
  const [secretVisible, setSecretVisible] = useState(false);
  const trafficRef = useRef<{ up: number; down: number; at: number } | null>(null);
  const ipReqIdRef = useRef(0);
  const [pageVisible, setPageVisible] = useState(
    () => typeof document === "undefined" || !document.hidden,
  );
  const tabRef = useRef<Tab>(tab);
  tabRef.current = tab;

  const airports = settingsPayload?.settings.airports || [];

  const run = useCallback(async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await fn();
    } catch (e) {
      setError(errMessage(e));
    } finally {
      setBusy(false);
    }
  }, []);

  const refreshStatus = useCallback(async () => {
    const s = await getStatus();
    setStatus(s);
    if (s.startupNotice) {
      setNotice(s.startupNotice);
    }
    return s;
  }, []);

  const syncKernelDraft = useCallback((s: AppSettings) => {
    setKernelDraft({
      mixedPort: portText(s.mixedPort || 7890),
      socksPort: portText(s.socksPort > 0 ? s.socksPort : 7891),
      socksOn: (s.socksPort || 0) > 0,
      httpPort: portText(s.httpPort > 0 ? s.httpPort : 7892),
      httpOn: (s.httpPort || 0) > 0,
      controllerPort: portText(controllerPort(s.externalController)),
      secret: s.secret || "",
      bindAddress: s.bindAddress || "",
      allowLan: !!s.allowLan,
      ipv6: !!s.ipv6,
    });
  }, []);

  const refreshSettings = useCallback(
    async (opts?: { preserveDraft?: boolean }) => {
      const payload = await getSettings();
      setSettingsPayload(payload);
      if (!opts?.preserveDraft) {
        syncKernelDraft(payload.settings);
      }
      try {
        setPolicyGroups(await getPolicyGroups());
      } catch {
        /* core may be down */
      }
      return payload;
    },
    [syncKernelDraft],
  );

  const refreshProxies = useCallback(async () => {
    try {
      setProxyGroup(await getProxyGroup());
    } catch {
      setProxyGroup(null);
    }
  }, []);

  const refreshAirportNodes = useCallback(async () => {
    try {
      const list = await listAirportNodes();
      const map: Record<string, string[]> = {};
      for (const item of list) map[item.id] = item.nodes || [];
      setAirportNodes(map);
    } catch {
      setAirportNodes({});
    }
  }, []);

  const refreshOutboundIp = useCallback(async () => {
    const reqId = ++ipReqIdRef.current;
    setIpLoading(true);
    try {
      const res = await getOutboundIp();
      if (reqId === ipReqIdRef.current) {
        setIpItems(res.items || []);
      }
    } catch {
      if (reqId === ipReqIdRef.current) {
        setIpItems([]);
      }
    } finally {
      if (reqId === ipReqIdRef.current) {
        setIpLoading(false);
      }
    }
  }, []);

  const refreshRules = useCallback(async () => {
    try {
      const res = await getRules();
      setRuleItems(res.items || []);
      if (res.targets?.length) setRuleTargets(res.targets);
    } catch {
      setRuleItems([]);
    }
    try {
      setPolicyGroups(await getPolicyGroups());
    } catch {
      setPolicyGroups(null);
    }
  }, []);

  const refreshLogs = useCallback(async () => {
    try {
      setLogEntries(parseLogLines(await readLogs(500)));
    } catch {
      setLogEntries([]);
    }
  }, []);

  const applySettingsPayload = async (payload: SettingsPayload) => {
    setSettingsPayload(payload);
    syncKernelDraft(payload.settings);
    setStatus(await refreshStatus());
    await refreshProxies();
    await refreshAirportNodes();
    try {
      setPolicyGroups(await getPolicyGroups());
    } catch {
      /* core may be down */
    }
  };

  useEffect(() => {
    const unlisten = listen<string>("tray-message", (event) => {
      const msg = (event.payload || "").trim();
      if (!msg) return;
      if (msg.includes("失败")) {
        setError(msg);
        setNotice(null);
      } else {
        setError(null);
        setNotice(msg);
      }
      void refreshStatus();
      void refreshSettings({ preserveDraft: tabRef.current === "kernel" });
      void refreshProxies();
    });
    return () => {
      void unlisten.then((off) => off());
    };
  }, [refreshProxies, refreshSettings, refreshStatus]);

  useEffect(() => {
    void run(async () => {
      await refreshStatus();
      await refreshSettings();
      await refreshProxies();
      await refreshAirportNodes();
      await refreshLogs();
      setAutostartState(await getAutostart());
    });
  }, [
    refreshAirportNodes,
    refreshLogs,
    refreshProxies,
    refreshSettings,
    refreshStatus,
    run,
  ]);

  useEffect(() => {
    setProxyExpanded((prev) => {
      const next = { ...prev };
      let changed = false;
      for (const item of airports) {
        if (next[item.id] === undefined) {
          next[item.id] = false;
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [airports]);

  useEffect(() => {
    if (tab === "nodes") void refreshAirportNodes();
  }, [tab, refreshAirportNodes, airports.length]);

  useEffect(() => {
    if (tab === "kernel") void refreshSettings();
  }, [tab, refreshSettings]);

  useEffect(() => {
    if (tab === "kernel" || !status || !settingsPayload) return;
    if (
      status.mixedPort !== settingsPayload.settings.mixedPort ||
      status.externalController !== settingsPayload.settings.externalController
    ) {
      void refreshSettings();
    }
  }, [
    tab,
    status?.mixedPort,
    status?.externalController,
    settingsPayload,
    refreshSettings,
  ]);

  useEffect(() => {
    const onVisibility = () => {
      const visible = !document.hidden;
      setPageVisible(visible);
      if (visible) {
        void refreshStatus();
        void refreshProxies();
        if (tabRef.current === "logs") void refreshLogs();
        if (tabRef.current === "rules") void refreshRules();
      } else {
        trafficRef.current = null;
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, [refreshLogs, refreshProxies, refreshRules, refreshStatus]);

  useEffect(() => {
    if (!pageVisible) return;
    const timer = window.setInterval(() => {
      void refreshStatus();
      void refreshProxies();
      if (tab === "logs") void refreshLogs();
      if (tab === "rules") void refreshRules();
    }, 2000);
    return () => window.clearInterval(timer);
  }, [pageVisible, refreshLogs, refreshProxies, refreshRules, refreshStatus, tab]);

  useEffect(() => {
    if (tab === "rules") void refreshRules();
  }, [tab, refreshRules, status?.running, settingsPayload?.company]);

  useEffect(() => {
    if (!status || status.starting) return;
    void refreshOutboundIp();
  }, [
    status?.running,
    status?.starting,
    status?.proxyEnabled,
    status?.proxyMode,
    status?.selectedProxy,
    refreshOutboundIp,
  ]);

  useEffect(() => {
    const name = proxyGroup?.now || status?.selectedProxy || "";
    if (!status?.running || !name.trim() || name === "DIRECT") return;
    let cancelled = false;
    void (async () => {
      try {
        const ms = await testProxyDelay(name);
        if (!cancelled) setDelays((prev) => ({ ...prev, [name]: ms }));
      } catch {
        if (!cancelled) setDelays((prev) => ({ ...prev, [name]: "bad" }));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [status?.running, status?.selectedProxy, proxyGroup?.now]);

  const refreshConnections = useCallback(async () => {
    try {
      const data = await getConnections();
      setConnections(Array.isArray(data.connections) ? data.connections : []);
      const now = Date.now();
      const up = data.uploadTotal || 0;
      const down = data.downloadTotal || 0;
      const prev = trafficRef.current;
      if (prev) {
        const dt = Math.max((now - prev.at) / 1000, 0.2);
        setUpRate(Math.max(0, (up - prev.up) / dt));
        setDownRate(Math.max(0, (down - prev.down) / dt));
      }
      trafficRef.current = { up, down, at: now };
    } catch {
      /* ignore */
    }
  }, []);

  useEffect(() => {
    if (!status?.running || !pageVisible) {
      trafficRef.current = null;
      setUpRate(0);
      setDownRate(0);
      if (!status?.running) setConnections([]);
      return;
    }
    void refreshConnections();
    const timer = window.setInterval(() => {
      void refreshConnections();
    }, 2000);
    return () => window.clearInterval(timer);
  }, [status?.running, pageVisible, refreshConnections]);

  const kernelVersion = useMemo(() => {
    const raw = status?.version?.version?.trim();
    if (!raw) return status?.running ? "—" : "未运行";
    return /^v/i.test(raw) ? raw : `v${raw}`;
  }, [status]);

  const currentNode = proxyGroup?.now || status?.selectedProxy || "未选择节点";
  const proxyOn = !!status?.proxyEnabled;
  const proxyMode = status?.proxyMode === "tun" ? "tun" : "system";

  const filteredLogs = logEntries.filter((item) => {
    if (logLevel !== "ALL" && item.level !== logLevel) return false;
    if (!logFilter.trim()) return true;
    return item.body.toLowerCase().includes(logFilter.trim().toLowerCase());
  });

  const filteredConnections = useMemo(() => {
    const q = connFilter.trim().toLowerCase();
    const list = connections.filter((conn) => {
      if (!q) return true;
      const haystack = [
        connectionTarget(conn),
        conn.metadata?.destinationIP || "",
        conn.metadata?.process || "",
        connectionChain(conn),
        connectionRule(conn),
        conn.metadata?.network || "",
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(q);
    });
    return [...list].sort((a, b) => {
      if (connSort === "traffic") {
        const ta = (a.upload || 0) + (a.download || 0);
        const tb = (b.upload || 0) + (b.download || 0);
        return tb - ta;
      }
      return Date.parse(b.start || "") - Date.parse(a.start || "");
    });
  }, [connections, connFilter, connSort]);

  return (
    <div className="app">
      {tab === "home" && (
        <div className="shell">
          <header className="hero">
            <div className="hero-top">
              <div className="brand-block">
                <LogoMark />
                <h1>AClash</h1>
              </div>
              <button
                className="hero-ver"
                type="button"
                title="内核设置"
                onClick={() => setTab("kernel")}
              >
                {kernelVersion} · :{status?.mixedPort ?? "-"}
              </button>
            </div>
            <div className="hero-center">
              <div className={`power-orb ${proxyOn ? "on" : ""}`}>
                <span className="power-ring" aria-hidden="true" />
                <span className="power-ring-glow" aria-hidden="true" />
                <button
                  className={`power ${proxyOn ? "on" : ""}`}
                  disabled={busy}
                  title={proxyOn ? "关闭代理" : "开启代理"}
                  onClick={() =>
                    void run(async () => {
                      setStatus(await setProxyEnabled(!proxyOn));
                    })
                  }
                >
                  <PowerIcon />
                </button>
              </div>
              <div className="hero-status">
                {!status || status.starting
                  ? "内核启动中…"
                  : !status.running
                    ? "内核未运行"
                    : proxyOn
                      ? "代理已开启"
                      : "代理未开启"}
              </div>
              <div className="hero-sub">
                {!status || status.starting
                  ? "正在初始化 mihomo 内核"
                  : !status.running
                    ? "请先启动内核后再开启代理"
                    : proxyOn
                      ? `流量正经由 ${proxyMode === "tun" ? "TUN" : "系统代理"} 接管`
                      : "点击上方按钮开启代理"}
              </div>
              <div className="hero-controls">
                <div className="seg compact">
                  <button
                    className={proxyMode === "tun" ? "active" : ""}
                    disabled={busy}
                    onClick={() =>
                      void run(async () => {
                        setStatus(await setProxyMode("tun"));
                      })
                    }
                  >
                    TUN 模式
                  </button>
                  <button
                    className={proxyMode === "system" ? "active" : ""}
                    disabled={busy}
                    onClick={() =>
                      void run(async () => {
                        setStatus(await setProxyMode("system"));
                      })
                    }
                  >
                    系统代理
                  </button>
                </div>
              </div>
            </div>
          </header>
          {error ? (
            <div className="error">
              <span>{error}</span>
              {!status?.elevated && error.includes("管理员") ? (
                <button
                  className="secondary banner-action"
                  type="button"
                  disabled={busy}
                  onClick={() => void run(async () => { await relaunchAsAdmin(); })}
                >
                  以管理员重启
                </button>
              ) : null}
            </div>
          ) : null}
          {notice ? (
            <div className="notice">
              <span>{notice}</span>
              {!status?.elevated && notice.includes("管理员") ? (
                <button
                  className="secondary banner-action"
                  type="button"
                  disabled={busy}
                  onClick={() => void run(async () => { await relaunchAsAdmin(); })}
                >
                  以管理员重启
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      )}

      {tab !== "home" && error ? (
        <div className="error">
          <span>{error}</span>
          {!status?.elevated && error.includes("管理员") ? (
            <button
              className="secondary banner-action"
              type="button"
              disabled={busy}
              onClick={() => void run(async () => { await relaunchAsAdmin(); })}
            >
              以管理员重启
            </button>
          ) : null}
        </div>
      ) : null}
      {tab !== "home" && notice ? <div className="notice">{notice}</div> : null}

      <main className="content">
        {tab === "home" && (() => {
          const totalNodes = airports.reduce(
            (sum, a) => sum + ((airportNodes[a.id]?.length || a.nodeCount) || 0),
            0,
          );
          const nodeDelay = delays[currentNode];
          const companyMeta = settingsPayload?.company || null;
          const companyOn = !!companyMeta?.enabled;

          const canTestNode =
            !!status?.running &&
            !!currentNode &&
            currentNode !== "DIRECT" &&
            currentNode !== "未选择节点";
          const runNodeCheck = () => {
            if (!canTestNode || nodeTesting) return;
            setNodeTesting(true);
            void (async () => {
              try {
                const ms = await testProxyDelay(currentNode);
                setDelays((prev) => ({ ...prev, [currentNode]: ms }));
              } catch {
                setDelays((prev) => ({ ...prev, [currentNode]: "bad" }));
              } finally {
                setNodeTesting(false);
              }
            })();
          };

          return (
          <div className="page page-home">
            <div className="page-body stack">
              <div className="speed-bar">
                <div className="speed-cell">
                  <div className="label">
                    <span className="arrow up">↑</span>
                    <span>上行速率</span>
                  </div>
                  <div className="value">{status?.running ? formatRate(upRate) : "—"}</div>
                </div>
                <div className="speed-divider" />
                <div className="speed-cell">
                  <div className="label">
                    <span className="arrow down">↓</span>
                    <span>下行速率</span>
                  </div>
                  <div className="value">{status?.running ? formatRate(downRate) : "—"}</div>
                </div>
              </div>

              <div className="card node-hero-card">
                <button
                  className="node-hero-left"
                  type="button"
                  onClick={() => setTab("nodes")}
                >
                  <HeroNodeBadge name={currentNode} />
                  <div className="node-hero-info">
                    <div className="title">{currentNode}</div>
                    <div className="desc">
                      {airports.length
                        ? `${airports.length} 个订阅 · ${totalNodes} 个节点`
                        : "未导入订阅 · 点击前往添加"}
                    </div>
                  </div>
                </button>
                <button
                  className={`chip company-check-chip ${
                    nodeDelay === "bad"
                      ? "bad"
                      : typeof nodeDelay === "number" || proxyOn
                        ? "ok"
                        : ""
                  }`}
                  type="button"
                  disabled={busy || nodeTesting}
                  title={canTestNode ? "点击测试当前节点延迟" : "前往代理页选择节点"}
                  onClick={() => {
                    if (canTestNode) {
                      runNodeCheck();
                    } else {
                      setTab("nodes");
                    }
                  }}
                >
                  {nodeTesting
                    ? "测速中"
                    : nodeDelay === "bad"
                      ? "超时"
                      : typeof nodeDelay === "number"
                        ? `${nodeDelay} ms`
                        : canTestNode
                          ? "测速"
                          : proxyOn
                            ? "代理中"
                            : "未开启"}
                </button>
              </div>

              <div className="card company-hero-card">
                <button
                  className="company-hero-main"
                  type="button"
                  onClick={() => setCompanyModalOpen(true)}
                >
                  <div className={`company-hero-badge ${companyOn ? "on" : ""}`}>
                    <svg
                      width="17"
                      height="17"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
                    </svg>
                  </div>
                  <div className="node-hero-info">
                    <div className="title">公司 VPN</div>
                    <div className="desc">
                      {companyMeta
                        ? companyOn
                          ? companyMeta.domain || companyMeta.endpoint || "WireGuard 已启用"
                          : "已关闭 · 点击查看配置"
                        : "未导入 · 点击导入 WireGuard"}
                    </div>
                  </div>
                </button>
                <div className="company-hero-right">
                  {companyMeta ? (
                    <button
                      className={`switch ${companyOn ? "on" : ""}`}
                      type="button"
                      disabled={busy}
                      title={companyOn ? "关闭公司 VPN" : "开启公司 VPN"}
                      onClick={() =>
                        void run(async () => {
                          await applySettingsPayload(await setCompanyEnabled(!companyOn));
                        })
                      }
                    />
                  ) : (
                    <button
                      className="chip ok"
                      type="button"
                      onClick={() => setCompanyModalOpen(true)}
                    >
                      导入
                    </button>
                  )}
                </div>
              </div>

              <div className="card soft ip-card">
                <div className="status-head">
                  <div className="title">当前出口</div>
                  <button
                    className="ghost linkish"
                    type="button"
                    onClick={() => setTab("kernel")}
                  >
                    内核 {formatMemory(status?.memoryBytes)} ›
                  </button>
                </div>
                {status && !status.running && !status.starting && (
                  <div className="ip-warn">
                    <div>
                      {status.lastError
                        ? `内核未运行：${status.lastError}`
                        : "内核当前未运行，请重新启动内核。"}
                    </div>
                    <button
                      className="secondary"
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          setStatus(await restartCore());
                          await refreshSettings();
                          await refreshProxies();
                          await refreshOutboundIp();
                        })
                      }
                    >
                      启动内核
                    </button>
                  </div>
                )}
                {status?.running && !status.starting && status.mixedPortBound === false && (
                  <div className="ip-warn">
                    <div>
                      端口 {status.mixedPort} 未被当前内核占用（可能被其他代理软件占用）。
                      此时切节点不会改变真实出口。
                    </div>
                    <button
                      className="secondary"
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          setStatus(await restartCore());
                          await refreshSettings();
                          await refreshProxies();
                          await refreshOutboundIp();
                        })
                      }
                    >
                      重启内核并重绑端口
                    </button>
                  </div>
                )}
                <div className="ip-chips">
                  {(ipItems.length
                    ? ipItems
                    : [
                        { key: "local", label: "本机", hint: "局域网地址", value: "—" },
                        {
                          key: "direct",
                          label: "直连",
                          hint: status?.tunEnabled
                            ? "TUN 开启时探测也可能被接管，仅供参考"
                            : "不走系统代理的公网出口",
                          value: "—",
                        },
                        { key: "proxy", label: "代理", hint: "经当前节点的公网 IP", value: "—" },
                      ]
                  ).map((item) => (
                    <button
                      className="ip-chip"
                      key={item.key}
                      type="button"
                      title={`${item.label}：${item.value}`}
                      onClick={() => {
                        setIpModalOpen(true);
                        if (!ipItems.length && !ipLoading) void refreshOutboundIp();
                      }}
                    >
                      <span className="k">{ipChipLabel(item.label)}</span>
                      <span className="v">{shortIp(item.value)}</span>
                    </button>
                  ))}
                </div>
              </div>
            </div>
          </div>
          );
        })()}

        {tab === "kernel" && (
          <div className="page kernel-page">
            <div className="page-head">
              <div className="section-head">
                <button className="ghost linkish" type="button" onClick={() => setTab("home")}>
                  返回
                </button>
                <h2 className="page-title">内核设置</h2>
                <button
                  className="icon-ghost"
                  disabled={busy}
                  title="重启内核"
                  type="button"
                  onClick={() =>
                    void run(async () => {
                      setStatus(await restartCore());
                      await refreshSettings();
                      await refreshProxies();
                    })
                  }
                >
                  <RefreshIcon />
                </button>
              </div>
            </div>
            <div className="page-body stack">
            {status && !status.running && !status.starting ? (
              <div className="ip-warn">
                <div>
                  {status.lastError
                    ? `内核未运行：${status.lastError}`
                    : "内核当前未运行，请检查端口设置后点击下方「应用并重启内核」。"}
                </div>
              </div>
            ) : null}
            {status?.running && !status.starting && status.mixedPortBound === false ? (
              <div className="ip-warn">
                <div>
                  当前混合端口 {status.mixedPort} 未绑定到本应用内核。请关闭占用该端口的其他代理，或改用下方空闲端口后「应用并重启内核」。
                </div>
              </div>
            ) : null}

            <div className="card soft kernel-card">
              <div className="kernel-row">
                <div className="label">内核版本</div>
                <div className="kernel-right muted">{kernelVersion}</div>
              </div>
            </div>

            <div className="card soft kernel-card">
              <div className="kernel-row">
                <div className="label">混合端口</div>
                <div className="kernel-right">
                  <input
                    className="kernel-input"
                    type="text"
                    inputMode="numeric"
                    value={kernelDraft.mixedPort}
                    onChange={(e) => {
                      const next = onPortTyping(e.target.value);
                      if (next === null) return;
                      setKernelDraft((d) => ({ ...d, mixedPort: next }));
                    }}
                  />
                  <button
                    className="icon-ghost"
                    type="button"
                    title="随机端口"
                    onClick={() =>
                      setKernelDraft((d) => ({
                        ...d,
                        mixedPort: String(randomPort()),
                      }))
                    }
                  >
                    ⟳
                  </button>
                </div>
              </div>

              <div className="kernel-row">
                <div className="label">Socks 端口</div>
                <div className="kernel-right">
                  <input
                    className="kernel-input"
                    type="text"
                    inputMode="numeric"
                    disabled={!kernelDraft.socksOn}
                    value={kernelDraft.socksPort}
                    onChange={(e) => {
                      const next = onPortTyping(e.target.value);
                      if (next === null) return;
                      setKernelDraft((d) => ({ ...d, socksPort: next }));
                    }}
                  />
                  <button
                    className="icon-ghost"
                    type="button"
                    title="随机端口"
                    disabled={!kernelDraft.socksOn}
                    onClick={() =>
                      setKernelDraft((d) => ({
                        ...d,
                        socksPort: String(randomPort()),
                      }))
                    }
                  >
                    ⟳
                  </button>
                  <button
                    className={`switch ${kernelDraft.socksOn ? "on" : ""}`}
                    type="button"
                    onClick={() =>
                      setKernelDraft((d) => ({ ...d, socksOn: !d.socksOn }))
                    }
                  />
                </div>
              </div>

              <div className="kernel-row">
                <div className="label">Http 端口</div>
                <div className="kernel-right">
                  <input
                    className="kernel-input"
                    type="text"
                    inputMode="numeric"
                    disabled={!kernelDraft.httpOn}
                    value={kernelDraft.httpPort}
                    onChange={(e) => {
                      const next = onPortTyping(e.target.value);
                      if (next === null) return;
                      setKernelDraft((d) => ({ ...d, httpPort: next }));
                    }}
                  />
                  <button
                    className="icon-ghost"
                    type="button"
                    title="随机端口"
                    disabled={!kernelDraft.httpOn}
                    onClick={() =>
                      setKernelDraft((d) => ({
                        ...d,
                        httpPort: String(randomPort()),
                      }))
                    }
                  >
                    ⟳
                  </button>
                  <button
                    className={`switch ${kernelDraft.httpOn ? "on" : ""}`}
                    type="button"
                    onClick={() =>
                      setKernelDraft((d) => ({ ...d, httpOn: !d.httpOn }))
                    }
                  />
                </div>
              </div>

              <div className="kernel-row">
                <div className="label">控制端口</div>
                <div className="kernel-right">
                  <input
                    className="kernel-input"
                    type="text"
                    inputMode="numeric"
                    value={kernelDraft.controllerPort}
                    onChange={(e) => {
                      const next = onPortTyping(e.target.value);
                      if (next === null) return;
                      setKernelDraft((d) => ({ ...d, controllerPort: next }));
                    }}
                  />
                  <button
                    className="icon-ghost"
                    type="button"
                    title="随机端口"
                    onClick={() =>
                      setKernelDraft((d) => ({
                        ...d,
                        controllerPort: String(randomPort()),
                      }))
                    }
                  >
                    ⟳
                  </button>
                </div>
              </div>

              <div className="kernel-row">
                <div className="label">监听地址</div>
                <div className="kernel-right grow">
                  <input
                    className="kernel-input wide"
                    type="text"
                    placeholder="默认 · 局域网开启时为 *"
                    value={kernelDraft.bindAddress}
                    onChange={(e) =>
                      setKernelDraft((d) => ({
                        ...d,
                        bindAddress: e.target.value,
                      }))
                    }
                  />
                </div>
              </div>

              <div className="kernel-row">
                <div className="label">访问密钥</div>
                <div className="kernel-right grow">
                  <input
                    className="kernel-input wide"
                    type={secretVisible ? "text" : "password"}
                    value={kernelDraft.secret}
                    onChange={(e) =>
                      setKernelDraft((d) => ({ ...d, secret: e.target.value }))
                    }
                  />
                  <button
                    className="icon-ghost"
                    type="button"
                    title="重新生成"
                    onClick={() =>
                      setKernelDraft((d) => ({ ...d, secret: newSecret() }))
                    }
                  >
                    ⟳
                  </button>
                  <button
                    className="ghost linkish"
                    type="button"
                    title={secretVisible ? "隐藏" : "显示"}
                    onClick={() => setSecretVisible((v) => !v)}
                  >
                    {secretVisible ? "隐藏" : "显示"}
                  </button>
                </div>
              </div>

              <div className="kernel-row">
                <div className="label">IPv6</div>
                <button
                  className={`switch ${kernelDraft.ipv6 ? "on" : ""}`}
                  type="button"
                  onClick={() =>
                    setKernelDraft((d) => ({ ...d, ipv6: !d.ipv6 }))
                  }
                />
              </div>

              <div className="kernel-row">
                <div className="label">允许局域网连接</div>
                <button
                  className={`switch ${kernelDraft.allowLan ? "on" : ""}`}
                  type="button"
                  onClick={() =>
                    setKernelDraft((d) => ({ ...d, allowLan: !d.allowLan }))
                  }
                />
              </div>
            </div>

            <button
              className="primary"
              disabled={busy || !settingsPayload}
              type="button"
              onClick={() =>
                void run(async () => {
                  if (!settingsPayload) return;
                  const mixed = parsePortInput(kernelDraft.mixedPort, "混合端口");
                  const api = parsePortInput(kernelDraft.controllerPort, "控制端口");
                  const socks = kernelDraft.socksOn
                    ? parsePortInput(kernelDraft.socksPort, "Socks 端口")
                    : 0;
                  const http = kernelDraft.httpOn
                    ? parsePortInput(kernelDraft.httpPort, "Http 端口")
                    : 0;
                  const usedPorts = [mixed, api];
                  if (socks > 0) usedPorts.push(socks);
                  if (http > 0) usedPorts.push(http);
                  if (new Set(usedPorts).size !== usedPorts.length) {
                    throw new Error("混合 / Socks / Http / 控制端口不能重复");
                  }
                  const patch: AppSettings = {
                    ...settingsPayload.settings,
                    mixedPort: mixed,
                    socksPort: socks,
                    httpPort: http,
                    externalController: `127.0.0.1:${api}`,
                    secret: kernelDraft.secret.trim() || settingsPayload.settings.secret,
                    allowLan: kernelDraft.allowLan,
                    ipv6: kernelDraft.ipv6,
                    bindAddress: kernelDraft.bindAddress.trim(),
                  };
                  await applySettingsPayload(await saveSettings(patch));
                })
              }
            >
              应用并重启内核
            </button>
            </div>
          </div>
        )}

        {tab === "rules" && (() => {
          const q = ruleFilter.trim().toLowerCase();
          const match = (item: RuleListItem) => {
            if (!q) return true;
            return (
              item.payload.toLowerCase().includes(q) ||
              item.proxy.toLowerCase().includes(q) ||
              item.ruleType.toLowerCase().includes(q)
            );
          };
          const customRules = ruleItems.filter((i) => i.group === "custom" || i.custom).filter(match);
          const mainRules = ruleItems.filter((i) => i.group === "main" && !i.custom).filter(match);
          const internalRules = ruleItems
            .filter((i) => i.group === "internal" && !i.custom)
            .filter(match);
          const renderRule = (item: RuleListItem, idx: number) => (
            <div
              className={`rule-card ${item.custom ? "custom" : ""} ${item.enabled ? "" : "off"}`}
              key={item.id || `${item.ruleType}-${item.payload}-${item.proxy}-${idx}`}
            >
              <div className="rule-main">
                <div className="rule-payload" title={item.payload}>
                  {item.payload || "(空)"}
                </div>
                <div className="rule-tags">
                  <span className="chip">{item.ruleType}</span>
                  <span className="chip ok">{item.proxy || "-"}</span>
                  {item.custom ? <span className="chip">自定义</span> : null}
                </div>
              </div>
              <div className="rule-side">
                <div className="rule-meta">
                  {item.custom
                    ? item.enabled
                      ? "自定义"
                      : "已停用"
                    : item.size != null && item.size >= 0
                      ? `条目 ${item.size}`
                      : item.group === "internal"
                        ? "内部"
                        : "系统"}
                </div>
                {item.custom && item.id ? (
                  <div className="rule-actions">
                    <button
                      className={`switch ${item.enabled ? "on" : ""}`}
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          const res = await setCustomRuleEnabled(item.id!, !item.enabled);
                          setRuleItems(res.items || []);
                          if (res.targets?.length) setRuleTargets(res.targets);
                        })
                      }
                    />
                    <button
                      className="ghost linkish"
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          const res = await removeCustomRule(item.id!);
                          setRuleItems(res.items || []);
                          if (res.targets?.length) setRuleTargets(res.targets);
                        })
                      }
                    >
                      删除
                    </button>
                  </div>
                ) : null}
              </div>
            </div>
          );
          return (
            <div className="page page-rules">
              <div className="page-head">
                <h2 className="page-title">分流规则</h2>
                <div className="toolbar">
                  <input
                    value={ruleFilter}
                    onChange={(e) => setRuleFilter(e.target.value)}
                    placeholder="筛选过滤"
                  />
                  <button
                    className="primary"
                    type="button"
                    disabled={busy}
                    onClick={() => {
                      setRuleDraft({
                        ruleType: "DOMAIN-SUFFIX",
                        payload: "",
                        target: ruleTargets.includes("PROXY")
                          ? "PROXY"
                          : ruleTargets[0] || "DIRECT",
                      });
                      setRuleModalOpen(true);
                    }}
                  >
                    新增规则
                  </button>
                </div>
              </div>
              <div className="page-body stack">
              <p className="muted rules-hint">
                公司 / 国内 / 国外 / Final 可切换出站；自定义规则优先于系统分流。
                Telegram / Discord 已强制走「国外」；其它 IP 直连软件若 Final 为直连
                可能没网，可改 Final 为 PROXY。
              </p>

              <div className="card soft policy-card">
                {(
                  [
                    ...(policyGroups?.company
                      ? [
                          {
                            key: "company" as const,
                            label: "公司",
                            hint: "公司域名 / 网段",
                            group: policyGroups.company,
                            fallback: policyGroups.company.now || "DIRECT",
                          },
                        ]
                      : []),
                    {
                      key: "domestic" as const,
                      label: "国内",
                      hint: "GeoSite/GeoIP 中国流量",
                      group: policyGroups?.domestic,
                      fallback: "DIRECT",
                    },
                    {
                      key: "foreign" as const,
                      label: "国外",
                      hint: "geolocation-!cn",
                      group: policyGroups?.foreign,
                      fallback: "PROXY",
                    },
                    {
                      key: "final" as const,
                      label: "Final",
                      hint: "其余未命中流量",
                      group: policyGroups?.finalGroup,
                      fallback: "PROXY",
                    },
                  ]
                ).map((row) => {
                  const now = row.group?.now || row.fallback;
                  const options = row.group?.all?.length
                    ? row.group.all
                    : ["DIRECT", "PROXY"];
                  return (
                    <div className="policy-row" key={row.key}>
                      <div>
                        <div className="label">{row.label}</div>
                        <div className="desc">{row.hint}</div>
                      </div>
                      <select
                        className="policy-select"
                        disabled={busy || !status?.running}
                        value={now}
                        onChange={(e) =>
                          void run(async () => {
                            const name =
                              row.key === "company"
                                ? "公司"
                                : row.key === "domestic"
                                  ? "国内"
                                  : row.key === "foreign"
                                    ? "国外"
                                    : "Final";
                            const res = await setPolicyGroup(name, e.target.value);
                            setPolicyGroups(res);
                            await refreshRules();
                          })
                        }
                      >
                        {options.map((opt) => (
                          <option key={opt} value={opt}>
                            {opt === "DIRECT"
                              ? "直连 DIRECT"
                              : opt === "PROXY"
                                ? "代理 PROXY"
                                : opt}
                          </option>
                        ))}
                      </select>
                    </div>
                  );
                })}
              </div>

              <div className="rule-section">
                <div className="rule-section-head">
                  <span>自定义规则</span>
                  <span className="count">{customRules.length}</span>
                </div>
                <div className="rule-list">
                  {customRules.map(renderRule)}
                  {!customRules.length ? (
                    <p className="muted">还没有自定义规则，点上方新增。</p>
                  ) : null}
                </div>
              </div>

              <div className="rule-section">
                <div className="rule-section-head">
                  <span>系统分流</span>
                  <span className="count">{mainRules.length}</span>
                </div>
                <div className="rule-list">
                  {mainRules.map(renderRule)}
                  {!mainRules.length ? <p className="muted">暂无系统规则。</p> : null}
                </div>
              </div>

              {internalRules.length > 0 ? (
                <div className="rule-section">
                  <button
                    className="rule-section-toggle"
                    type="button"
                    onClick={() => setShowInternalRules((v) => !v)}
                  >
                    <span>内部规则（内网 / 探测）</span>
                    <span className="count">
                      {internalRules.length} · {showInternalRules ? "收起" : "展开"}
                    </span>
                  </button>
                  {showInternalRules ? (
                    <div className="rule-list">{internalRules.map(renderRule)}</div>
                  ) : null}
                </div>
              ) : null}
              </div>
            </div>
          );
        })()}

        {tab === "nodes" && (() => {
          const grouped = new Set(Object.values(airportNodes).flat());
          const orphans = (proxyGroup?.all || []).filter(
            (n) => n !== "DIRECT" && !grouped.has(n),
          );
          const renderNode = (name: string) => {
            const active = (proxyGroup?.now || status?.selectedProxy) === name;
            const delay = delays[name];
            return (
              <button
                key={name}
                className={`policy node-row ${active ? "active" : ""}`}
                disabled={busy}
                type="button"
                onClick={() =>
                  void run(async () => {
                    await selectProxyNode(name);
                    await refreshProxies();
                    await refreshStatus();
                  })
                }
              >
                <div>
                  <div className="title">
                    <NodeFlag name={name} />
                    <span>{name}</span>
                  </div>
                  <div className="desc">{active ? "当前出站" : "点击选用"}</div>
                </div>
                <span
                  className={`chip ${
                    delay === "bad" ? "bad" : typeof delay === "number" ? "ok" : ""
                  }`}
                  onClick={(e) => {
                    e.stopPropagation();
                    if (!status?.running || busy) return;
                    void (async () => {
                      try {
                        const ms = await testProxyDelay(name);
                        setDelays((prev) => ({ ...prev, [name]: ms }));
                      } catch {
                        setDelays((prev) => ({ ...prev, [name]: "bad" }));
                      }
                    })();
                  }}
                >
                  {delay === "bad"
                    ? "超时"
                    : typeof delay === "number"
                      ? `${delay} ms`
                      : "测速"}
                </span>
              </button>
            );
          };
          return (
            <div className="page page-proxies">
              <div className="page-head">
                <h2 className="page-title">代理</h2>
                <div className="toolbar">
                  <p className="muted" style={{ margin: 0, flex: 1 }}>
                    展开订阅选择节点，右侧可更新或管理
                  </p>
                  <button
                    className="secondary"
                    disabled={busy || !status?.running || !(proxyGroup?.all || []).length}
                    type="button"
                    onClick={() =>
                      void run(async () => {
                        const names = (proxyGroup?.all || []).filter((n) => n !== "DIRECT");
                        const results = await testProxyDelays(names);
                        setDelays((prev) => {
                          const next: Record<string, number | "bad"> = { ...prev };
                          for (const item of results) {
                            next[item.name] = item.delay ?? "bad";
                          }
                          return next;
                        });
                      })
                    }
                  >
                    测速
                  </button>
                  <button
                    className="primary"
                    disabled={busy}
                    type="button"
                    onClick={() => {
                      setAirportUrl("");
                      setImportModalOpen(true);
                    }}
                  >
                    添加
                  </button>
                </div>
              </div>
              <div className="page-body stack">
                <section className="proxy-section company-item">
                  <div className="proxy-section-head">
                    <div className="proxy-section-main">
                      <div className="proxy-section-title">
                        <strong>公司 VPN</strong>
                      </div>
                      <div className="proxy-section-meta">
                        <span>
                          {settingsPayload?.company
                            ? settingsPayload.company.endpoint
                            : "选择 WireGuard conf 文件导入"}
                        </span>
                      </div>
                    </div>
                    <span
                      className={`chip ${settingsPayload?.company?.enabled ? "ok" : ""}`}
                    >
                      {settingsPayload?.company?.enabled
                        ? "已启用"
                        : settingsPayload?.company
                          ? "已关闭"
                          : "未导入"}
                    </span>
                    <button
                      className="secondary"
                      type="button"
                      onClick={() => setCompanyModalOpen(true)}
                    >
                      配置
                    </button>
                  </div>
                </section>

                {airports.map((item) => {
                  const used = (item.upload || 0) + (item.download || 0);
                  const total = item.total || 0;
                  const percent = total > 0 ? Math.min(100, (used / total) * 100) : 0;
                  const nodes = airportNodes[item.id] || [];
                  const expanded = !!proxyExpanded[item.id];
                  return (
                    <section className="proxy-section" key={item.id}>
                      <div className="proxy-section-head">
                        <button
                          className="proxy-section-toggle"
                          type="button"
                          onClick={() =>
                            setProxyExpanded((prev) => ({
                              ...prev,
                              [item.id]: !prev[item.id],
                            }))
                          }
                        >
                          <span className={`chevron ${expanded ? "open" : ""}`}>›</span>
                          <div className="proxy-section-main">
                            <div className="proxy-section-title">
                              <strong>{item.name}</strong>
                              <span className="count">{nodes.length || item.nodeCount}</span>
                            </div>
                            <div className="proxy-section-meta">
                              <span>
                                {total > 0 ? `${formatBytes(used)} / ${formatBytes(total)}` : ""}
                              </span>
                              <span>{formatExpire(item.expire)}</span>
                            </div>
                            {total > 0 ? (
                              <div className="proxy-group-bar">
                                <span style={{ width: `${percent}%` }} />
                              </div>
                            ) : null}
                          </div>
                        </button>
                        <div className="proxy-section-actions">
                          <button
                            className="icon-ghost"
                            type="button"
                            title="更新"
                            disabled={busy || !item.url}
                            onClick={() =>
                              void run(async () => {
                                await applySettingsPayload(await updateAirport(item.id));
                              })
                            }
                          >
                            <RefreshIcon />
                          </button>
                          <button
                            className="icon-ghost"
                            type="button"
                            title="管理"
                            disabled={busy}
                            onClick={() =>
                              setManageAirport({
                                id: item.id,
                                name: item.name,
                                url: item.url || "",
                              })
                            }
                          >
                            ⓘ
                          </button>
                        </div>
                      </div>
                      {expanded ? (
                        <div className="proxy-section-body">
                          <div className="node-list">
                            {nodes.map((name) => renderNode(name))}
                            {!nodes.length ? (
                              <p className="muted">该订阅暂无节点，可点更新拉取。</p>
                            ) : null}
                          </div>
                        </div>
                      ) : null}
                    </section>
                  );
                })}

                {!airports.length ? (
                  <p className="muted">还没有订阅，点上方「添加」导入。</p>
                ) : null}

                {orphans.length ? (
                  <section className="proxy-section">
                    <div className="proxy-section-head">
                      <div className="proxy-section-main">
                        <div className="proxy-section-title">
                          <strong>其他节点</strong>
                          <span className="count">{orphans.length}</span>
                        </div>
                      </div>
                    </div>
                    <div className="proxy-section-body">
                      <div className="node-list">
                        {orphans.map((name) => renderNode(name))}
                      </div>
                    </div>
                  </section>
                ) : null}
              </div>
            </div>
          );
        })()}

        {tab === "logs" && (
          <div className="page page-logs">
            <div className="page-head">
              <div className="logs-head-row">
                <div className="seg compact">
                  <button
                    className={logsView === "logs" ? "active" : ""}
                    type="button"
                    onClick={() => setLogsView("logs")}
                  >
                    实时日志
                  </button>
                  <button
                    className={logsView === "connections" ? "active" : ""}
                    type="button"
                    onClick={() => {
                      setLogsView("connections");
                      if (status?.running) void refreshConnections();
                    }}
                  >
                    活跃连接 ({connections.length})
                  </button>
                </div>
              </div>
              {logsView === "logs" ? (
                <div className="toolbar">
                  <input
                    value={logFilter}
                    onChange={(e) => setLogFilter(e.target.value)}
                    placeholder="筛选过滤"
                  />
                  <select value={logLevel} onChange={(e) => setLogLevel(e.target.value)}>
                    <option value="ALL">全部</option>
                    <option value="INFO">INFO</option>
                    <option value="WARN">WARN</option>
                    <option value="ERROR">ERROR</option>
                    <option value="FATAL">FATAL</option>
                    <option value="DEBUG">DEBUG</option>
                  </select>
                  <button
                    className="icon-ghost log-tool danger-icon"
                    disabled={busy}
                    title="清空日志"
                    onClick={() =>
                      void run(async () => {
                        await clearLogs();
                        setLogEntries([]);
                      })
                    }
                  >
                    <TrashIcon />
                  </button>
                </div>
              ) : (
                <div className="toolbar">
                  <input
                    value={connFilter}
                    onChange={(e) => setConnFilter(e.target.value)}
                    placeholder="搜索域名 / 进程 / 规则 / 出站"
                  />
                  <select
                    value={connSort}
                    onChange={(e) => setConnSort(e.target.value as "recent" | "traffic")}
                  >
                    <option value="recent">最新</option>
                    <option value="traffic">按流量</option>
                  </select>
                  <button
                    className="icon-ghost log-tool danger-icon"
                    disabled={busy || !status?.running || !connections.length}
                    title="断开全部连接"
                    onClick={() =>
                      void run(async () => {
                        await closeConnections();
                        setConnections([]);
                        setNotice("已断开全部活跃连接");
                      })
                    }
                  >
                    <TrashIcon />
                  </button>
                </div>
              )}
            </div>
            {logsView === "logs" ? (
              <div className="page-body log-list">
                {filteredLogs.map((item) => (
                  <div className="log-card" key={item.id}>
                    <div className="head">
                      <span className={`level lv-${item.level.toLowerCase()}`}>{item.level}</span>
                      <span className="time">{item.time}</span>
                    </div>
                    <div className="body">{item.body}</div>
                  </div>
                ))}
                {!filteredLogs.length ? <p className="muted">暂无日志。</p> : null}
              </div>
            ) : (
              <div className="page-body log-list">
                {filteredConnections.map((conn) => {
                  const target = connectionTarget(conn);
                  const net = (conn.metadata?.network || "tcp").toUpperCase();
                  const proc = conn.metadata?.process?.trim();
                  const chain = connectionChain(conn);
                  const rule = connectionRule(conn);
                  const isClosing = closingConnId === conn.id;
                  return (
                    <div className="conn-card" key={conn.id}>
                      <div className="conn-top">
                        <div className="conn-target" title={target}>
                          <span className={`conn-proto proto-${net.toLowerCase()}`}>{net}</span>
                          <span className="conn-host">{target}</span>
                        </div>
                        <button
                          className="conn-close"
                          type="button"
                          disabled={busy || isClosing}
                          title="断开此连接"
                          onClick={() => {
                            setClosingConnId(conn.id);
                            void (async () => {
                              try {
                                await closeConnection(conn.id);
                                setConnections((prev) => prev.filter((c) => c.id !== conn.id));
                              } catch (e) {
                                setError(errMessage(e));
                              } finally {
                                setClosingConnId(null);
                              }
                            })();
                          }}
                        >
                          {isClosing ? "…" : "断开"}
                        </button>
                      </div>
                      <div className="conn-meta">
                        <span className="conn-chain">{chain}</span>
                        {proc ? <span className="conn-proc">{proc}</span> : null}
                        {rule ? <span className="conn-rule">{rule}</span> : null}
                      </div>
                      <div className="conn-foot">
                        <span className="conn-traffic">
                          ↑ {formatBytes(conn.upload || 0)} · ↓ {formatBytes(conn.download || 0)}
                        </span>
                        <span className="time">{formatDuration(conn.start)}</span>
                      </div>
                    </div>
                  );
                })}
                {!filteredConnections.length ? (
                  <p className="muted">
                    {status?.running ? "当前没有活跃连接。" : "内核未运行。"}
                  </p>
                ) : null}
              </div>
            )}
          </div>
        )}

        {tab === "settings" && (
          <div className="page page-settings">
            <div className="page-head">
              <h2 className="page-title">设置</h2>
            </div>
            <div className="page-body stack">
              <div className="setting-row">
                <div>
                  <div className="label">运行权限</div>
                  <div className="desc">
                    {status?.elevated
                      ? "当前为管理员权限（支持 TUN 模式与管理员自启）"
                      : "当前为普通权限（开启 TUN 需以管理员身份重启）"}
                  </div>
                </div>
                {status?.elevated ? (
                  <span className="chip ok">管理员</span>
                ) : (
                  <button
                    className="secondary"
                    type="button"
                    disabled={busy}
                    onClick={() =>
                      void run(async () => {
                        await relaunchAsAdmin();
                      })
                    }
                  >
                    以管理员重启
                  </button>
                )}
              </div>
              <div className="setting-row">
                <div>
                  <div className="label">开机自启</div>
                  <div className="desc">
                    {status?.elevated
                      ? "登录后以管理员权限自动启动（支持 TUN）"
                      : "登录后自动启动（系统代理模式；如需 TUN 自启请先以管理员重启）"}
                  </div>
                </div>
                <button
                  className={`switch ${autostart ? "on" : ""}`}
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      setAutostartState(await setAutostart(!autostart));
                    })
                  }
                />
              </div>
              <div className="setting-row">
                <div>
                  <div className="label">刷新活跃连接</div>
                  <div className="desc">
                    断开当前全部连接，切换网络或休眠唤醒异常时可立即恢复
                  </div>
                </div>
                <button
                  className="secondary"
                  type="button"
                  disabled={busy || !status?.running}
                  onClick={() =>
                    void run(async () => {
                      await closeConnections();
                      setNotice("已断开全部活跃连接");
                    })
                  }
                >
                  刷新
                </button>
              </div>
              <div className="setting-row">
                <div>
                  <div className="label">数据目录</div>
                  <div className="desc">
                    {status?.dataDir || "存放配置、订阅缓存与运行日志"}
                  </div>
                </div>
                <button
                  className="secondary"
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      await openDataDir();
                    })
                  }
                >
                  打开
                </button>
              </div>
            </div>
            <button
              className="danger quit-btn"
              disabled={busy}
              onClick={() => void quitApp()}
            >
              退出应用
            </button>
          </div>
        )}
      </main>

      {manageAirport ? (
        <div className="modal-mask" onClick={() => setManageAirport(null)}>
          <div className="modal modal-sm" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h3>{manageAirport.name}</h3>
              <button className="ghost" type="button" onClick={() => setManageAirport(null)}>
                关闭
              </button>
            </div>
            <p className="hint">更新、测速、重命名与删除在此集中处理。</p>
            <div className="manage-actions">
              <button
                className="secondary"
                type="button"
                disabled={busy || !manageAirport.url}
                onClick={() =>
                  void run(async () => {
                    await applySettingsPayload(await updateAirport(manageAirport.id));
                    setManageAirport(null);
                  })
                }
              >
                更新订阅
              </button>
              <button
                className="secondary"
                type="button"
                disabled={busy || !status?.running}
                onClick={() =>
                  void run(async () => {
                    const nodes = airportNodes[manageAirport.id] || [];
                    if (nodes.length) {
                      const results = await testProxyDelays(nodes);
                      setDelays((prev) => {
                        const next: Record<string, number | "bad"> = { ...prev };
                        for (const r of results) next[r.name] = r.delay ?? "bad";
                        return next;
                      });
                    }
                    setManageAirport(null);
                  })
                }
              >
                测速此订阅
              </button>
              <button
                className="secondary"
                type="button"
                disabled={busy}
                onClick={() => {
                  setRenameModal({ id: manageAirport.id, name: manageAirport.name });
                  setRenameValue(manageAirport.name);
                  setManageAirport(null);
                }}
              >
                重命名
              </button>
              <button
                className="danger"
                type="button"
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    await applySettingsPayload(await removeAirport(manageAirport.id));
                    setManageAirport(null);
                  })
                }
              >
                删除
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {importModalOpen ? (
        <div className="modal-mask" onClick={() => setImportModalOpen(false)}>
          <div className="modal modal-sm" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h3>添加订阅</h3>
              <button className="ghost" type="button" onClick={() => setImportModalOpen(false)}>
                关闭
              </button>
            </div>
            <p className="hint">粘贴订阅链接，或选择本地 Clash / Mihomo YAML 文件。</p>
            <div className="field">
              <label>订阅网址</label>
              <input
                value={airportUrl}
                onChange={(e) => setAirportUrl(e.target.value)}
                placeholder="https://..."
              />
            </div>
            <div className="row" style={{ marginTop: 12 }}>
              <button
                className="secondary"
                type="button"
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    const selectedFile = await open({
                      multiple: false,
                      filters: [{ name: "YAML", extensions: ["yaml", "yml", "txt"] }],
                    });
                    if (typeof selectedFile === "string") {
                      await applySettingsPayload(await addAirportFile(selectedFile));
                      setImportModalOpen(false);
                      setAirportUrl("");
                    }
                  })
                }
              >
                本地文件
              </button>
              <button
                className="primary"
                type="button"
                disabled={busy || !airportUrl.trim()}
                onClick={() =>
                  void run(async () => {
                    await applySettingsPayload(await addAirportUrl(airportUrl.trim()));
                    setImportModalOpen(false);
                    setAirportUrl("");
                  })
                }
              >
                导入
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {ipModalOpen ? (
        <div className="modal-mask" onClick={() => setIpModalOpen(false)}>
          <div className="modal modal-sm" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h3>当前 IP</h3>
              <button className="ghost" type="button" onClick={() => setIpModalOpen(false)}>
                关闭
              </button>
            </div>
            <p className="hint">本机 / 直连 / 代理出口详情。TUN 开启时直连探测仅供参考。</p>
            <div className="ip-detail-list">
              {(ipItems.length
                ? ipItems
                : [
                    { key: "local", label: "本机 IP", hint: "局域网地址", value: "—" },
                    {
                      key: "direct",
                      label: "直连 IP",
                      hint: status?.tunEnabled
                        ? "TUN 开启时探测也可能被接管，仅供参考"
                        : "不走系统代理的公网出口",
                      value: "—",
                    },
                    { key: "proxy", label: "代理出口", hint: "经当前节点的公网 IP", value: "—" },
                  ]
              ).map((item) => (
                <div className="ip-detail-row" key={item.key}>
                  <div className="ip-meta">
                    <span className="k">{item.label}</span>
                    <span className="hint">{item.hint}</span>
                  </div>
                  <span className="v">{item.value}</span>
                </div>
              ))}
            </div>
            <div className="row" style={{ marginTop: 12 }}>
              <button
                className="primary"
                type="button"
                disabled={ipLoading}
                onClick={() => void refreshOutboundIp()}
              >
                {ipLoading ? "查询中…" : "刷新"}
              </button>
            </div>
          </div>
        </div>
      ) : null}

      <nav className="tabs">
        {(
          [
            ["home", "首页"],
            ["nodes", "代理"],
            ["rules", "规则"],
            ["logs", "日志"],
            ["settings", "设置"],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            className={`tab ${tab === id ? "active" : ""}`}
            onClick={() => setTab(id)}
          >
            <TabIcon id={id} />
            <span>{label}</span>
          </button>
        ))}
      </nav>

      {ruleModalOpen ? (
        <div className="modal-mask" onClick={() => setRuleModalOpen(false)}>
          <div className="modal modal-sm" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h3>新增规则</h3>
              <button className="ghost" type="button" onClick={() => setRuleModalOpen(false)}>
                关闭
              </button>
            </div>
            <p className="hint">匹配到的地址将按你选择的出站转发，优先级高于内置分流。</p>
            <div className="field">
              <label>类型</label>
              <select
                value={ruleDraft.ruleType}
                onChange={(e) =>
                  setRuleDraft((d) => ({ ...d, ruleType: e.target.value }))
                }
              >
                <option value="DOMAIN">DOMAIN（完整域名）</option>
                <option value="DOMAIN-SUFFIX">DOMAIN-SUFFIX（后缀）</option>
                <option value="DOMAIN-KEYWORD">DOMAIN-KEYWORD（关键字）</option>
                <option value="IP-CIDR">IP-CIDR</option>
                <option value="IP-CIDR6">IP-CIDR6</option>
              </select>
            </div>
            <div className="field">
              <label>匹配内容</label>
              <input
                autoFocus
                value={ruleDraft.payload}
                onChange={(e) =>
                  setRuleDraft((d) => ({ ...d, payload: e.target.value }))
                }
                placeholder="例如 google.com 或 10.0.0.0/24"
              />
            </div>
            <div className="field">
              <label>出站</label>
              <select
                value={ruleDraft.target}
                onChange={(e) =>
                  setRuleDraft((d) => ({ ...d, target: e.target.value }))
                }
              >
                {ruleTargets.map((t) => (
                  <option key={t} value={t}>
                    {t}
                  </option>
                ))}
              </select>
            </div>
            <div className="row">
              <button
                className="secondary"
                type="button"
                onClick={() => setRuleModalOpen(false)}
              >
                取消
              </button>
              <button
                className="primary"
                type="button"
                disabled={busy || !ruleDraft.payload.trim()}
                onClick={() =>
                  void run(async () => {
                    const res = await addCustomRule({
                      ruleType: ruleDraft.ruleType,
                      payload: ruleDraft.payload.trim(),
                      target: ruleDraft.target,
                      enabled: true,
                    });
                    setRuleItems(res.items || []);
                    if (res.targets?.length) setRuleTargets(res.targets);
                    setRuleModalOpen(false);
                  })
                }
              >
                添加
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {renameModal ? (
        <div
          className="modal-mask"
          onClick={() => {
            setRenameModal(null);
            setRenameValue("");
          }}
        >
          <div className="modal modal-sm" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h3>重命名订阅</h3>
              <button
                className="ghost"
                type="button"
                onClick={() => {
                  setRenameModal(null);
                  setRenameValue("");
                }}
              >
                关闭
              </button>
            </div>
            <div className="field">
              <label>名称</label>
              <input
                autoFocus
                value={renameValue}
                onChange={(e) => setRenameValue(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    const next = renameValue.trim();
                    if (!next || busy) return;
                    void run(async () => {
                      await applySettingsPayload(
                        await renameAirport(renameModal.id, next),
                      );
                      setRenameModal(null);
                      setRenameValue("");
                    });
                  }
                }}
                placeholder="订阅显示名称"
              />
            </div>
            <div className="row">
              <button
                className="secondary"
                type="button"
                onClick={() => {
                  setRenameModal(null);
                  setRenameValue("");
                }}
              >
                取消
              </button>
              <button
                className="primary"
                type="button"
                disabled={busy || !renameValue.trim()}
                onClick={() =>
                  void run(async () => {
                    const next = renameValue.trim();
                    if (!next) return;
                    await applySettingsPayload(
                      await renameAirport(renameModal.id, next),
                    );
                    setRenameModal(null);
                    setRenameValue("");
                  })
                }
              >
                保存
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {companyModalOpen ? (
        <div className="modal-mask" onClick={() => setCompanyModalOpen(false)}>
          <div className="modal modal-sm" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h3>公司 VPN</h3>
              <button className="ghost" onClick={() => setCompanyModalOpen(false)}>
                关闭
              </button>
            </div>
            <p className="hint">
              只需导入 WireGuard conf。域名从 DNS / Endpoint 识别，网段来自
              AllowedIPs。导入后用开关启停。
            </p>
            <div className="company-enable-row">
              <div>
                <div className="label">启用公司 VPN</div>
                <div className="desc">
                  {settingsPayload?.company
                    ? "关闭后保留已导入配置，可随时再开"
                    : "请先选择 conf 文件导入"}
                </div>
              </div>
              <button
                className={`switch ${settingsPayload?.company?.enabled ? "on" : ""}`}
                type="button"
                disabled={busy || !settingsPayload?.company}
                onClick={() =>
                  void run(async () => {
                    const next = !settingsPayload?.company?.enabled;
                    await applySettingsPayload(await setCompanyEnabled(next));
                  })
                }
              />
            </div>
            <div className="row company-actions">
              <button
                className="primary"
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    const selected = await open({
                      multiple: false,
                      filters: [{ name: "WireGuard", extensions: ["conf", "txt"] }],
                    });
                    if (typeof selected !== "string") return;
                    await applySettingsPayload(await enableCompanyFromFile(selected));
                  })
                }
              >
                {settingsPayload?.company ? "重新导入" : "选择文件导入"}
              </button>
              {settingsPayload?.company ? (
                <button
                  className="ghost linkish"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      await applySettingsPayload(await clearCompanyWg());
                    })
                  }
                >
                  清除配置
                </button>
              ) : null}
            </div>
            {settingsPayload?.company ? (
              <div className="company-status">
                <div>
                  {settingsPayload.company.enabled ? "已启用" : "已关闭"} ·{" "}
                  {settingsPayload.company.name || "公司VPN"}
                </div>
                <div>端点：{settingsPayload.company.endpoint}</div>
                <div>
                  域名：
                  {settingsPayload.company.domain ||
                    settingsPayload.company.domains.join(", ")}
                </div>
                <div>网段：{settingsPayload.company.cidrs.join(", ")}</div>
                <div>DNS：{settingsPayload.company.dnsServers.join(", ")}</div>
                {settingsPayload.company.allowedIps?.length ? (
                  <div>
                    Allowed IPs：{settingsPayload.company.allowedIps.join(", ")}
                  </div>
                ) : null}
                <div>
                  MTU：{settingsPayload.company.mtu ?? "自动"} · Keepalive：
                  {settingsPayload.company.persistentKeepalive ?? 0}s
                </div>
                {settingsPayload.company.conflictIps?.length ? (
                  <div>冲突 IP：{settingsPayload.company.conflictIps.join(", ")}</div>
                ) : null}
              </div>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}

export default App;
