import { X509Certificate } from "node:crypto";
import { getServers } from "node:dns";
import { isIPv4 } from "node:net";
import { networkInterfaces } from "node:os";
import { connect, getCACertificates } from "node:tls";
import { Agent, WebSocket as DirectSocket } from "undici";
import { RouteSelectionError, validateHttpsOrigin, type TrustedComputerRoutes } from "@talos/sdk-browser";

type Hosts = TrustedComputerRoutes["hosts"];
const mismatch = () => new RouteSelectionError("originOrPeerMismatch", "Direct peer does not match the approved endpoint.", "direct");
const unavailable = () => new RouteSelectionError("noLocalRoute", "No eligible local interface.", "direct");
const unsupported = () => new RouteSelectionError("directUnsupported", "IPv6 direct routes are unsupported on this platform.", "direct");
const ipv4 = (ip: string) => ip.split(".").reduce((value, part) => (value << 8) | Number(part), 0);

// Require one unambiguous directly attached subnet. Do not resolve DNS,
// enumerate neighbors or send packets to infer local reachability.
function directSource(ip: string, interfaces = networkInterfaces()) {
  if (!isIPv4(ip)) {
    if (ip.startsWith("[") && ip.endsWith("]")) {
      validateHttpsOrigin("https://" + ip, "direct");
      throw unsupported();
    }
    throw mismatch();
  }
  validateHttpsOrigin("https://" + ip, "direct");
  const peer = ipv4(ip);
  const addresses = Object.values(interfaces).flat();
  if (addresses.some(info => info?.address === ip)) throw unavailable();
  const matches = addresses.filter(info => {
    if (!info || info.internal || info.family !== "IPv4" || !info.cidr) return false;
    const mask = ipv4(info.netmask);
    const bits = Number(info.cidr.split("/")[1]);
    const minBits = ip.startsWith("10.") ? 8 : ip.startsWith("172.") ? 12 : 16;
    if (bits < minBits || bits > 30 || mask !== (-1 << (32 - bits))) return false;
    if ((peer & mask) !== (ipv4(info.address) & mask)) return false;
    if ((peer & ~mask) === 0 || (peer & ~mask) === ~mask) throw unavailable();
    return true;
  });
  if (matches.length !== 1 || !matches[0]) throw unavailable();
  return matches[0].address;
}

function directPins(hosts: Hosts) {
  const pins = new Map<string, X509Certificate>();
  for (const pin of hosts) {
    if (pin.certificatePem === undefined) continue;
    if (!pin.origin) throw mismatch();
    validateHttpsOrigin(pin.origin, "direct");
    const { hostname } = new URL(pin.origin);
    if (!/^-----BEGIN CERTIFICATE-----[A-Za-z0-9+=/\r\n]+-----END CERTIFICATE-----$/.test(pin.certificatePem.trim())) throw mismatch();
    const cert = new X509Certificate(pin.certificatePem);
    if (!isIPv4(hostname) || !cert.checkIP(hostname) || cert.ca ||
        (pins.has(pin.origin) && !pins.get(pin.origin)!.raw.equals(cert.raw))) throw mismatch();
    pins.set(pin.origin, cert);
  }
  return pins;
}

function directAgent(target: URL, cert: X509Certificate | undefined, localAddress: string, signal: AbortSignal) {
  const host = target.hostname;
  const port = Number(target.port || 443);
  return new Agent({
    connect(options, callback) {
      try {
        signal.throwIfAborted();
        if (options.hostname !== host || Number(options.port || 443) !== port ||
            options.protocol !== "https:" || options.httpSocket || directSource(host) !== localAddress) throw mismatch();
      } catch (error) {
        callback(error instanceof RouteSelectionError ? error : mismatch(), null);
        return;
      }
      // Open a TCP/TLS socket ourselves. Neither system proxies nor the
      // process-wide fetch dispatcher may select an alternative destination.
      const tlsOptions = {
        host, port, localAddress, family: 4, ca: cert?.toString() ?? getCACertificates("default"),
        rejectUnauthorized: true, allowPartialTrustChain: !!cert, ALPNProtocols: ["http/1.1"],
      };
      const socket = connect(tlsOptions);
      const cancel = () => socket.destroy(new Error("Direct connection cancelled."));
      signal.addEventListener("abort", cancel, { once: true });
      const failed = (error: NodeJS.ErrnoException) => {
        signal.removeEventListener("abort", cancel);
        if (error.code === "EACCES" || error.code === "EPERM") {
          callback(new RouteSelectionError("osLocalNetworkPermissionDenied", "OS denied local network access.", "direct"), null);
        } else if (error.code?.startsWith("ERR_SSL_") || error.code?.startsWith("ERR_TLS_") ||
                   error.code?.includes("CERT") || error.code === "UNABLE_TO_VERIFY_LEAF_SIGNATURE") {
          callback(new RouteSelectionError("tlsVerificationFailed", "Direct TLS verification failed.", "direct"), null);
        } else callback(error, null);
      };
      socket.once("error", failed);
      const timeout = () => socket.destroy(new Error("Direct handshake timed out."));
      socket.setTimeout(5000, timeout);
      socket.once("secureConnect", () => {
        signal.removeEventListener("abort", cancel);
        socket.removeListener("error", failed);
        socket.removeListener("timeout", timeout);
        socket.setTimeout(0);
        try {
          if (!socket.authorized || socket.remoteAddress !== host || socket.remotePort !== port ||
              socket.localAddress !== localAddress || directSource(host) !== localAddress ||
              (cert && !cert.raw.equals(socket.getPeerCertificate().raw))) throw mismatch();
        } catch {
          socket.destroy();
          callback(mismatch(), null);
          return;
        }
        callback(null, socket);
      });
    },
  });
}

export class DesktopLan {
  private hosts: Hosts = [];
  private approved = new Map<string, string>();
  private pins = new Map<string, X509Certificate>();
  private agents = new Map<string, { source: string; agent: Agent }>();
  private generation = new AbortController();
  private snapshot = "";
  private timer?: NodeJS.Timeout;
  private disposed = false;
  constructor(private readonly changed: () => void) {}

  configure(hosts: Hosts) {
    if (this.disposed) return;
    this.invalidate();
    this.pins = directPins(hosts);
    this.hosts = hosts;
  }

  private captureNetwork(): { interfaces: ReturnType<typeof networkInterfaces>; snapshot: string } {
    try {
      const interfaces = networkInterfaces();
      return { interfaces, snapshot: JSON.stringify([interfaces, getServers()]) };
    } catch {
      return { interfaces: {}, snapshot: "" };
    }
  }

  // Called only after the SDK authenticated this exact Computer and origin.
  approve(computerId: string, origin: string) {
    if (this.disposed) throw mismatch();
    validateHttpsOrigin(origin, "direct");
    const { interfaces, snapshot } = this.captureNetwork();
    if (!snapshot) {
      if (this.snapshot || this.approved.size || this.agents.size) {
        this.invalidate();
        this.changed();
      }
      throw unavailable();
    }
    if (this.snapshot && this.snapshot !== snapshot) {
      this.invalidate();
      this.changed();
      throw new RouteSelectionError("transportLostBeforeDispatch", "Direct route invalidated by network change.", "direct");
    }
    directSource(new URL(origin).hostname, interfaces);
    this.snapshot = snapshot;
    this.approved.set(computerId, origin);
    if (!this.timer) {
      this.timer = setInterval(() => this.checkNetwork(), 1000);
      this.timer.unref();
    }
  }

  private checkNetwork() {
    if (this.disposed || !this.snapshot) return;
    const { snapshot } = this.captureNetwork();
    if (!snapshot || snapshot !== this.snapshot) {
      this.invalidate();
      this.changed();
    }
  }

  invalidate() {
    clearInterval(this.timer);
    this.timer = undefined;
    this.snapshot = "";
    this.approved.clear();
    const previous = this.generation;
    this.generation = new AbortController();
    for (const { agent } of this.agents.values()) void agent.destroy();
    this.agents.clear();
    previous.abort();
  }

  dispose() {
    this.disposed = true;
    this.pins.clear();
    this.hosts = [];
    this.invalidate();
  }

  permitted(computerId: string) {
    if (this.disposed) return false;
    const fixed = this.hosts.filter(host => host.computerId === computerId);
    return !fixed.length || fixed.some(host => host.certificatePem !== undefined);
  }

  private dispatcher(url: URL, probe?: AbortSignal) {
    if (this.disposed) throw mismatch();
    const signal = this.generation.signal;
    const { interfaces, snapshot } = this.captureNetwork();
    if (this.snapshot && (!snapshot || snapshot !== this.snapshot)) {
      this.invalidate();
      this.changed();
      throw new RouteSelectionError("transportLostBeforeDispatch", "Direct route invalidated by network change.", "direct");
    }
    signal.throwIfAborted();
    const cert = this.pins.get(url.origin);
    if (!this.snapshot || !snapshot || ![...this.approved.values()].includes(url.origin)) throw mismatch();
    const source = directSource(url.hostname, interfaces);
    // A timed-out probe must also cancel its pending TCP/TLS handshake.
    if (probe) return directAgent(url, cert, source, AbortSignal.any([signal, probe]));
    const current = this.agents.get(url.origin);
    if (current && current.source !== source) throw mismatch();
    if (current) return current.agent;
    const agent = directAgent(url, cert, source, signal);
    this.agents.set(url.origin, { source, agent });
    return agent;
  }

  readonly fetch: typeof fetch = async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : input);
    if (!isIPv4(url.hostname)) return fetch(input, init);
    init?.signal?.throwIfAborted();
    const probe = url.pathname === "/v1/route-sessions/challenge" ? init?.signal ?? undefined : undefined;
    const dispatcher = this.dispatcher(url, probe);
    const options = { ...init, dispatcher, redirect: "manual" as const, credentials: "omit" as const };
    try {
      return await fetch(input, options);
    } catch (error) {
      if (error instanceof Error && error.cause instanceof RouteSelectionError) throw error.cause;
      throw error;
    } finally {
      if (probe) void dispatcher.close();
    }
  };

  readonly openSocket = (url: string) => {
    const target = new URL(url);
    if (target.protocol !== "wss:" || !isIPv4(target.hostname)) throw mismatch();
    target.protocol = "https:";
    return new DirectSocket(url, { dispatcher: this.dispatcher(target) }) as unknown as WebSocket;
  };
}
