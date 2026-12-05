// StudioZea licence service. The app sends { action, device_id, ... } and gets back a
// signed token (Ed25519) it checks with the public key built into it:
//   trial      - the first contact of a PC starts its 14 day trial (the same end after)
//   activate   - a licence key on this PC (within the licence's PC limit)
//   check      - the licence again (revoked / expired / still on this PC)
//   deactivate - frees this PC's place on the licence
//   pubkey     - the public key (for building the app)
//   admin_*    - the owner's licence page in the app: list / create / change licences and
//                free PCs; allowed for an owner licence key on a PC activated on it
// The signing seed is in the vault (public.license_signing_seed, service role only).
import { createClient } from "npm:@supabase/supabase-js@2.49.4";
import * as ed from "npm:@noble/ed25519@2.2.3";

const TRIAL_DAYS = 14;
// offline: a token is good this long after the last check
const GRACE_DAYS = 30;

const sb = createClient(Deno.env.get("SUPABASE_URL")!, Deno.env.get("SUPABASE_SERVICE_ROLE_KEY")!, {
  auth: { persistSession: false },
});

let seed: Uint8Array | null = null;
async function signingKey(): Promise<Uint8Array> {
  if (!seed) {
    const { data, error } = await sb.rpc("license_signing_seed");
    if (error || !data) throw new Error("no signing key");
    seed = Uint8Array.from(atob(data as string), (c) => c.charCodeAt(0));
  }
  return seed;
}

const b64u = (b: Uint8Array) => {
  let s = "";
  for (const x of b) s += String.fromCharCode(x);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
};

async function sign(payload: Record<string, unknown>): Promise<string> {
  const body = new TextEncoder().encode(JSON.stringify(payload));
  const sig = await ed.signAsync(body, await signingKey());
  return `${b64u(body)}.${b64u(sig)}`;
}

// the app's webview (tauri://localhost, http://tauri.localhost) calls this with fetch
const CORS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "POST, OPTIONS",
  "Access-Control-Allow-Headers": "content-type",
  "Access-Control-Max-Age": "86400",
};
const json = (o: unknown, status = 200) =>
  new Response(JSON.stringify(o), { status, headers: { ...CORS, "Content-Type": "application/json" } });
const now = () => Math.floor(Date.now() / 1000);
const secs = (iso: string) => Math.floor(new Date(iso).getTime() / 1000);

Deno.serve(async (req) => {
  if (req.method === "OPTIONS") return new Response(null, { status: 204, headers: CORS });
  if (req.method !== "POST") return json({ error: "method" }, 405);
  let b: Record<string, unknown>;
  try {
    b = await req.json();
  } catch {
    return json({ error: "bad_request" }, 400);
  }
  const action = String(b.action ?? "");
  try {
    if (action === "pubkey") return json({ pubkey: b64u(await ed.getPublicKeyAsync(await signingKey())) });
    const device = String(b.device_id ?? "");
    const deviceName = String(b.device_name ?? "").slice(0, 80);
    const version = String(b.app_version ?? "").slice(0, 20);
    if (!/^[0-9a-f]{32,64}$/.test(device)) return json({ error: "device" }, 400);
    const t = now();
    const stamp = new Date().toISOString();

    if (action === "trial") {
      const { data: row } = await sb.from("trials").select("started_at").eq("device_id", device).maybeSingle();
      let started = row?.started_at as string | undefined;
      if (!row) {
        const ins = await sb.from("trials").insert({ device_id: device, device_name: deviceName, app_version: version }).select("started_at").single();
        if (ins.error) {
          // two first calls at once: the other one made the row
          const again = await sb.from("trials").select("started_at").eq("device_id", device).single();
          if (again.error) return json({ error: "server" }, 500);
          started = again.data.started_at;
        } else started = ins.data.started_at;
      } else {
        await sb.from("trials").update({ last_seen: stamp, app_version: version }).eq("device_id", device);
      }
      const end = secs(started!) + TRIAL_DAYS * 86400;
      return json({ token: await sign({ v: 1, kind: "trial", device, trial_end: end, iat: t, check_by: t + GRACE_DAYS * 86400 }) });
    }

    if (action === "activate" || action === "check" || action === "deactivate") {
      const key = String(b.key ?? "").toUpperCase().replace(/\s+/g, "");
      if (!/^SZ(-[0-9A-Z]{4}){4}$/.test(key)) return json({ error: "not_found" }, 404);
      const { data: lic } = await sb.from("licenses").select("id, name, plan, max_devices, expires_at, revoked").eq("key", key).maybeSingle();
      if (!lic) return json({ error: "not_found" }, 404);
      if (action === "deactivate") {
        await sb.from("activations").delete().eq("license_id", lic.id).eq("device_id", device);
        return json({ ok: true });
      }
      if (lic.revoked) return json({ error: "revoked" }, 403);
      const exp = lic.expires_at ? secs(lic.expires_at) : null;
      if (exp !== null && exp < t) return json({ error: "expired", expires_at: exp }, 403);
      const { data: act } = await sb.from("activations").select("id").eq("license_id", lic.id).eq("device_id", device).maybeSingle();
      if (!act) {
        if (action === "check") return json({ error: "not_activated" }, 403);
        if (lic.max_devices !== null) {
          const { count } = await sb.from("activations").select("id", { count: "exact", head: true }).eq("license_id", lic.id);
          if ((count ?? 0) >= lic.max_devices) return json({ error: "device_limit", max_devices: lic.max_devices }, 403);
        }
        const ins = await sb.from("activations").insert({ license_id: lic.id, device_id: device, device_name: deviceName, app_version: version });
        if (ins.error) return json({ error: "server" }, 500);
      } else {
        await sb.from("activations").update({ last_seen: stamp, app_version: version, device_name: deviceName }).eq("id", act.id);
      }
      const checkBy = Math.min(exp ?? Infinity, t + GRACE_DAYS * 86400);
      return json({ token: await sign({ v: 1, kind: "license", device, key, name: lic.name, plan: lic.plan, exp, iat: t, check_by: checkBy }) });
    }
    if (action.startsWith("admin_")) return await admin(action, b, device);
    return json({ error: "action" }, 400);
  } catch (e) {
    console.error(e);
    return json({ error: "server" }, 500);
  }
});

const PLANS = ["lifetime", "annual"];
const cleanText = (v: unknown, n: number) => (v == null ? null : String(v).trim().slice(0, n) || null);
// max_devices: a whole number 1..1000, or null for any number of PCs
function maxDevices(v: unknown): number | null | undefined {
  if (v === null) return null;
  const n = Number(v);
  return Number.isInteger(n) && n >= 1 && n <= 1000 ? n : undefined;
}
function expiry(v: unknown): string | null | undefined {
  if (v === null) return null;
  const d = new Date(String(v));
  return isNaN(d.getTime()) ? undefined : d.toISOString();
}

// the owner's page: an owner licence key, activated on the PC that asks
async function admin(action: string, b: Record<string, unknown>, device: string): Promise<Response> {
  const key = String(b.key ?? "").toUpperCase().replace(/\s+/g, "");
  const { data: own } = await sb.from("licenses").select("id, plan, revoked").eq("key", key).maybeSingle();
  if (!own || own.plan !== "owner" || own.revoked) return json({ error: "forbidden" }, 403);
  const { data: act } = await sb.from("activations").select("id").eq("license_id", own.id).eq("device_id", device).maybeSingle();
  if (!act) return json({ error: "forbidden" }, 403);

  if (action === "admin_list") {
    const { data: lics, error } = await sb
      .from("licenses")
      .select("id, key, name, contact, plan, max_devices, expires_at, revoked, note, created_at, activations(id, device_id, device_name, app_version, first_seen, last_seen)")
      .order("created_at", { ascending: false });
    if (error) return json({ error: "server" }, 500);
    const { count } = await sb.from("trials").select("device_id", { count: "exact", head: true });
    return json({ licenses: lics, trials: count ?? 0 });
  }
  if (action === "admin_create") {
    const name = cleanText(b.name, 120);
    const plan = String(b.plan ?? "lifetime");
    const md = b.max_devices === undefined ? 1 : maxDevices(b.max_devices);
    const exp = b.expires_at === undefined ? null : expiry(b.expires_at);
    if (!name || !PLANS.includes(plan) || md === undefined || exp === undefined) return json({ error: "bad_request" }, 400);
    const { data, error } = await sb
      .from("licenses")
      .insert({ name, plan, max_devices: md, expires_at: exp, contact: cleanText(b.contact, 200), note: cleanText(b.note, 500) })
      .select("id, key, name, contact, plan, max_devices, expires_at, revoked, note, created_at")
      .single();
    if (error) return json({ error: "server" }, 500);
    return json({ license: { ...data, activations: [] } });
  }
  if (action === "admin_update") {
    const id = String(b.id ?? "");
    const { data: lic } = await sb.from("licenses").select("id, plan").eq("id", id).maybeSingle();
    if (!lic) return json({ error: "not_found" }, 404);
    const ch: Record<string, unknown> = {};
    if ("name" in b) {
      const n = cleanText(b.name, 120);
      if (!n) return json({ error: "bad_request" }, 400);
      ch.name = n;
    }
    if ("contact" in b) ch.contact = cleanText(b.contact, 200);
    if ("note" in b) ch.note = cleanText(b.note, 500);
    // the owner licence keeps its plan and cannot be turned off from the app
    if (lic.plan !== "owner") {
      if ("revoked" in b) ch.revoked = b.revoked === true;
      if ("plan" in b) {
        if (!PLANS.includes(String(b.plan))) return json({ error: "bad_request" }, 400);
        ch.plan = String(b.plan);
      }
      if ("max_devices" in b) {
        const md = maxDevices(b.max_devices);
        if (md === undefined) return json({ error: "bad_request" }, 400);
        ch.max_devices = md;
      }
      if ("expires_at" in b) {
        const e = expiry(b.expires_at);
        if (e === undefined) return json({ error: "bad_request" }, 400);
        ch.expires_at = e;
      }
    }
    const { error } = await sb.from("licenses").update(ch).eq("id", id);
    if (error) return json({ error: "server" }, 500);
    return json({ ok: true });
  }
  if (action === "admin_free") {
    const { error } = await sb.from("activations").delete().eq("id", String(b.activation_id ?? ""));
    if (error) return json({ error: "server" }, 500);
    return json({ ok: true });
  }
  return json({ error: "action" }, 400);
}
