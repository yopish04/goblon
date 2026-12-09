-- StudioZea accounts (Google login, as Adobe does): profiles, packages and prices, orders
-- paid by bank transfer (a payment gateway later), licences per account (they stack), the
-- PCs of an account, one trial per account and per PC, settings and an activity log.
--
-- The app talks to the "license" edge function only (service role, license_claim /
-- license_release); the website (customer portal and admin dashboard) reads and writes
-- these tables under row level security and calls the RPCs below. An admin is a signed-in
-- account whose confirmed email is in private.admin_emails (not in this repo).

-- ------------------------------------------------------------------ helpers

create or replace function private.touch() returns trigger
language plpgsql set search_path = '' as $$
begin
  new.updated_at := now();
  return new;
end $$;

-- the role of the request ('authenticated', 'anon', 'service_role'; null inside the database)
create or replace function private.request_role() returns text
language sql stable set search_path = '' as $$
  select nullif(current_setting('request.jwt.claims', true), '')::jsonb ->> 'role'
$$;

-- an account is an admin: its confirmed email is listed
create or replace function private.is_admin_user(p_user uuid) returns boolean
language sql stable security definer set search_path = '' as $$
  select exists (
    select 1 from auth.users u join private.admin_emails a on a.email = lower(u.email)
    where u.id = p_user and u.email_confirmed_at is not null
  )
$$;

create or replace function private.is_admin() returns boolean
language sql stable security definer set search_path = '' as $$
  select private.is_admin_user((select auth.uid()))
$$;

create or replace function private.require_admin() returns void
language plpgsql stable security definer set search_path = '' as $$
begin
  if not private.is_admin() then
    raise exception 'Hanya untuk admin' using errcode = '42501';
  end if;
end $$;

-- ------------------------------------------------------------------ activity log

create table public.audit_log (
  id bigint generated always as identity primary key,
  at timestamptz not null default now(),
  actor uuid,
  actor_email text,
  action text not null,
  target text,
  detail jsonb
);
create index audit_log_at_idx on public.audit_log (at desc);
alter table public.audit_log enable row level security;
create policy "audit log: admins read" on public.audit_log for select to authenticated
  using ((select private.is_admin()));

create or replace function private.log_as(p_actor uuid, p_action text, p_target text, p_detail jsonb default null)
returns void language sql security definer set search_path = '' as $$
  insert into public.audit_log (actor, actor_email, action, target, detail)
  values (p_actor, (select email from auth.users where id = p_actor), p_action, p_target, p_detail)
$$;

create or replace function private.log(p_action text, p_target text, p_detail jsonb default null)
returns void language sql security definer set search_path = '' as $$
  select private.log_as((select auth.uid()), p_action, p_target, p_detail)
$$;

-- a row added / changed / removed (only the changed fields of an update)
create or replace function private.audit_row() returns trigger
language plpgsql security definer set search_path = '' as $$
declare
  d jsonb;
  target text;
begin
  if tg_op = 'INSERT' then
    d := to_jsonb(new);
    target := new.id::text;
  elsif tg_op = 'DELETE' then
    d := to_jsonb(old);
    target := old.id::text;
  else
    select coalesce(jsonb_object_agg(n.key, jsonb_build_array(o.value, n.value)), '{}'::jsonb) into d
    from jsonb_each(to_jsonb(new)) n join jsonb_each(to_jsonb(old)) o using (key)
    where n.value is distinct from o.value and n.key not in ('updated_at');
    if d = '{}'::jsonb then
      return new;
    end if;
    target := new.id::text;
  end if;
  perform private.log(tg_table_name || '.' || lower(tg_op), target, d);
  return coalesce(new, old);
end $$;

-- ------------------------------------------------------------------ profiles

create table public.profiles (
  id uuid primary key references auth.users(id) on delete cascade,
  email text not null,
  full_name text check (length(full_name) <= 120),
  avatar_url text check (length(avatar_url) <= 500),
  business_name text check (length(business_name) <= 120),
  phone text check (length(phone) <= 30),
  blocked boolean not null default false,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);
create index profiles_email_idx on public.profiles (email);
alter table public.profiles enable row level security;
create policy "profiles: own or admin read" on public.profiles for select to authenticated
  using (id = (select auth.uid()) or (select private.is_admin()));
create policy "profiles: own or admin edit" on public.profiles for update to authenticated
  using (id = (select auth.uid()) or (select private.is_admin()))
  with check (id = (select auth.uid()) or (select private.is_admin()));

-- from the website the id, email and start date never change (the email follows the
-- Google account); a customer edits only their name, business and phone
create or replace function private.profiles_guard() returns trigger
language plpgsql security definer set search_path = '' as $$
begin
  if private.request_role() = 'authenticated' then
    new.id := old.id;
    new.email := old.email;
    new.created_at := old.created_at;
    if not private.is_admin() then
      new.avatar_url := old.avatar_url;
      new.blocked := old.blocked;
    end if;
  end if;
  new.updated_at := now();
  return new;
end $$;
create trigger profiles_guard before update on public.profiles
  for each row execute function private.profiles_guard();
create trigger profiles_audit after update on public.profiles
  for each row execute function private.audit_row();

-- ------------------------------------------------------------------ packages and prices

create table public.plans (
  id uuid primary key default gen_random_uuid(),
  name text not null check (length(name) between 1 and 80),
  description text check (length(description) <= 500),
  features text[] not null default '{}',
  -- rupiah
  price bigint not null default 0 check (price >= 0),
  -- null = forever
  duration_days int check (duration_days is null or duration_days between 1 and 36500),
  max_devices int not null default 2 check (max_devices between 1 and 1000),
  highlight boolean not null default false,
  active boolean not null default false,
  sort int not null default 0,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);
alter table public.plans enable row level security;
create trigger plans_touch before update on public.plans for each row execute function private.touch();
create trigger plans_audit after insert or update or delete on public.plans
  for each row execute function private.audit_row();
create policy "plans: active ones are public" on public.plans for select to anon using (active);
create policy "plans: active ones, all for admins" on public.plans for select to authenticated
  using (active or (select private.is_admin()));
create policy "plans: admins add" on public.plans for insert to authenticated
  with check ((select private.is_admin()));
create policy "plans: admins change" on public.plans for update to authenticated
  using ((select private.is_admin())) with check ((select private.is_admin()));
create policy "plans: admins delete" on public.plans for delete to authenticated
  using ((select private.is_admin()));

-- drafts: the admin fills in the prices and turns them on
insert into public.plans (name, description, features, price, duration_days, max_devices, sort) values
  ('Bulanan', 'Semua fitur, bayar per bulan.', array['Semua fitur DTF dan sablon', 'Update selama aktif', '2 PC'], 0, 30, 2, 1),
  ('Tahunan', 'Semua fitur selama setahun, lebih hemat.', array['Semua fitur DTF dan sablon', 'Update selama aktif', '2 PC'], 0, 365, 2, 2),
  ('Selamanya', 'Bayar sekali, dipakai selamanya.', array['Semua fitur DTF dan sablon', 'Update selamanya', '2 PC'], 0, null, 2, 3);

-- ------------------------------------------------------------------ settings (one row)

create table public.settings (
  id int primary key default 1 check (id = 1),
  trial_days int not null default 14 check (trial_days between 0 and 365),
  -- the app works this long without a licence check
  offline_days int not null default 30 check (offline_days between 1 and 365),
  -- a customer may remove this many PCs per 30 days themselves
  device_moves int not null default 3 check (device_moves between 0 and 100),
  -- an unpaid order lapses after this many days
  order_days int not null default 3 check (order_days between 1 and 60),
  -- add 1..999 rupiah to a transfer, so a payment is easy to match
  unique_code boolean not null default true,
  -- [{ "bank": "BCA", "number": "...", "holder": "..." }]
  banks jsonb not null default '[]'::jsonb check (jsonb_typeof(banks) = 'array'),
  whatsapp text check (length(whatsapp) <= 30),
  payment_note text check (length(payment_note) <= 1000),
  -- the invoice header: { "name", "address", "email", "phone" }
  company jsonb not null default '{"name": "StudioZea"}'::jsonb check (jsonb_typeof(company) = 'object'),
  -- a payment gateway later; its secret key goes in the vault, never here
  midtrans jsonb not null default '{"enabled": false, "production": false, "client_key": ""}'::jsonb
    check (jsonb_typeof(midtrans) = 'object'),
  updated_at timestamptz not null default now()
);
insert into public.settings (id) values (1);
alter table public.settings enable row level security;
create trigger settings_touch before update on public.settings for each row execute function private.touch();
create trigger settings_audit after update on public.settings for each row execute function private.audit_row();
create policy "settings: everyone reads" on public.settings for select to anon, authenticated using (true);
create policy "settings: admins change" on public.settings for update to authenticated
  using ((select private.is_admin())) with check ((select private.is_admin()));

-- ------------------------------------------------------------------ orders

create sequence public.order_number_seq;

create table public.orders (
  id uuid primary key default gen_random_uuid(),
  number text not null unique,
  user_id uuid references public.profiles(id) on delete set null,
  email text not null,
  plan_id uuid references public.plans(id) on delete set null,
  -- the package as it was ordered
  plan_name text not null,
  duration_days int,
  max_devices int not null,
  price bigint not null,
  unique_code int not null default 0,
  -- to pay: price + unique code
  amount bigint not null,
  method text not null default 'manual' check (method in ('manual', 'midtrans')),
  status text not null default 'pending' check (status in ('pending', 'paid', 'cancelled', 'expired', 'refunded')),
  -- the transfer receipt in storage (payment-proofs/<user>/<order>/...)
  proof_path text,
  customer_note text check (length(customer_note) <= 500),
  admin_note text check (length(admin_note) <= 500),
  payment_ref text,
  license_id uuid,
  created_at timestamptz not null default now(),
  expires_at timestamptz,
  paid_at timestamptz,
  confirmed_by text
);
create index orders_user_idx on public.orders (user_id, created_at desc);
create index orders_status_idx on public.orders (status, created_at desc);
create index orders_plan_idx on public.orders (plan_id);
alter table public.orders enable row level security;
create policy "orders: own or admin read" on public.orders for select to authenticated
  using (user_id = (select auth.uid()) or (select private.is_admin()));
create policy "orders: admins change" on public.orders for update to authenticated
  using ((select private.is_admin())) with check ((select private.is_admin()));

-- SZ-261209-0001
create or replace function private.next_order_number() returns text
language sql volatile security definer set search_path = '' as $$
  select 'SZ-' || to_char(now() at time zone 'Asia/Jakarta', 'YYMMDD') || '-' ||
         lpad(nextval('public.order_number_seq')::text, 4, '0')
$$;

-- ------------------------------------------------------------------ licences per account

alter table public.licenses drop constraint if exists licenses_plan_check;
alter table public.licenses alter column name drop not null;
alter table public.licenses alter column plan set default 'Lisensi';
alter table public.licenses alter column max_devices set default 2;
alter table public.licenses
  add column user_id uuid references public.profiles(id) on delete cascade,
  -- for an account that does not exist yet: linked on its first sign-in
  add column email text check (email is null or email = lower(email)),
  add column plan_id uuid references public.plans(id) on delete set null,
  add column order_id uuid references public.orders(id) on delete set null,
  add column starts_at timestamptz not null default now(),
  add column source text not null default 'admin' check (source in ('legacy', 'admin', 'order', 'voucher'));
update public.licenses set source = 'legacy';
create index licenses_user_idx on public.licenses (user_id);
create index licenses_email_idx on public.licenses (email) where user_id is null;
create index licenses_plan_idx on public.licenses (plan_id);
create index licenses_order_idx on public.licenses (order_id);
alter table public.orders add constraint orders_license_id_fkey
  foreign key (license_id) references public.licenses(id) on delete set null;
create index orders_license_idx on public.orders (license_id);
-- one policy per action (the old one was for all actions)
drop policy "admins manage licences" on public.licenses;
create policy "licences: own or admin read" on public.licenses for select to authenticated
  using (user_id = (select auth.uid()) or (select private.is_admin()));
create policy "licences: admins add" on public.licenses for insert to authenticated
  with check ((select private.is_admin()));
create policy "licences: admins change" on public.licenses for update to authenticated
  using ((select private.is_admin())) with check ((select private.is_admin()));
create policy "licences: admins delete" on public.licenses for delete to authenticated
  using ((select private.is_admin()));
create trigger licenses_audit after insert or update or delete on public.licenses
  for each row execute function private.audit_row();

-- ------------------------------------------------------------------ PCs per account

drop table public.activations;

create table public.devices (
  id uuid primary key default gen_random_uuid(),
  user_id uuid not null references public.profiles(id) on delete cascade,
  -- a hash of the machine id (Windows MachineGuid)
  device_id text not null check (device_id ~ '^[0-9a-f]{32,64}$'),
  device_name text check (length(device_name) <= 80),
  app_version text check (length(app_version) <= 20),
  first_seen timestamptz not null default now(),
  last_seen timestamptz not null default now(),
  unique (user_id, device_id)
);
alter table public.devices enable row level security;
create policy "devices: own or admin read" on public.devices for select to authenticated
  using (user_id = (select auth.uid()) or (select private.is_admin()));

create table public.device_removals (
  id bigint generated always as identity primary key,
  user_id uuid not null references public.profiles(id) on delete cascade,
  device_id text not null,
  device_name text,
  by_admin boolean not null default false,
  at timestamptz not null default now()
);
create index device_removals_user_idx on public.device_removals (user_id, at desc);
alter table public.device_removals enable row level security;
create policy "device removals: own or admin read" on public.device_removals for select to authenticated
  using (user_id = (select auth.uid()) or (select private.is_admin()));

-- ------------------------------------------------------------------ trial

-- one trial per account
create table public.account_trials (
  user_id uuid primary key references public.profiles(id) on delete cascade,
  started_at timestamptz not null default now(),
  ends_at timestamptz not null
);
alter table public.account_trials enable row level security;
create policy "account trials: own or admin read" on public.account_trials for select to authenticated
  using (user_id = (select auth.uid()) or (select private.is_admin()));

-- a PC gives a trial to one account only (a new Google account on it gets none)
alter table public.trials rename to trial_devices;
alter table public.trial_devices add column user_id uuid references public.profiles(id) on delete set null;
create index trial_devices_user_idx on public.trial_devices (user_id);
drop policy "admins see trials" on public.trial_devices;
create policy "trial devices: own or admin read" on public.trial_devices for select to authenticated
  using (user_id = (select auth.uid()) or (select private.is_admin()));
-- support: the PC may start a trial again
create policy "trial devices: admins remove" on public.trial_devices for delete to authenticated
  using ((select private.is_admin()));

-- ------------------------------------------------------------------ new accounts

create or replace function private.on_auth_user() returns trigger
language plpgsql security definer set search_path = '' as $$
declare
  meta jsonb := coalesce(new.raw_user_meta_data, '{}'::jsonb);
begin
  insert into public.profiles (id, email, full_name, avatar_url)
  values (new.id, lower(coalesce(new.email, '')),
          left(coalesce(meta ->> 'full_name', meta ->> 'name'), 120),
          left(coalesce(meta ->> 'avatar_url', meta ->> 'picture'), 500))
  on conflict (id) do update set
    email = excluded.email,
    full_name = coalesce(public.profiles.full_name, excluded.full_name),
    avatar_url = coalesce(excluded.avatar_url, public.profiles.avatar_url);
  -- licences given to this email before the account existed
  if new.email_confirmed_at is not null and new.email is not null then
    update public.licenses set user_id = new.id where user_id is null and email = lower(new.email);
  end if;
  return new;
end $$;

create trigger on_auth_user_change
  after insert or update of email, email_confirmed_at, raw_user_meta_data on auth.users
  for each row execute function private.on_auth_user();

-- ------------------------------------------------------------------ licence time of an account

-- active: a licence covers now; ends_at: the end of the unbroken covered time from now
-- (licences bought ahead start where the last one ends); lifetime: one never ends;
-- max_devices: the PC limit of the licences in force (null = any number); plan: the name
-- of the one in force that lasts longest
create or replace function private.coverage(p_user uuid,
  out active boolean, out lifetime boolean, out ends_at timestamptz, out max_devices int, out plan text)
language plpgsql stable security definer set search_path = '' as $$
#variable_conflict use_column
declare
  r record;
  t constant timestamptz := now();
  frontier timestamptz := now();
  unlimited boolean;
begin
  active := false;
  lifetime := false;
  for r in
    select l.starts_at, l.expires_at from public.licenses l
    where l.user_id = p_user and not l.revoked and (l.expires_at is null or l.expires_at > t)
    order by l.starts_at
  loop
    exit when r.starts_at > frontier;
    active := true;
    if r.expires_at is null then
      lifetime := true;
      exit;
    end if;
    frontier := greatest(frontier, r.expires_at);
  end loop;
  ends_at := case when active and not lifetime then frontier end;
  select bool_or(l.max_devices is null), max(l.max_devices) into unlimited, max_devices
  from public.licenses l
  where l.user_id = p_user and not l.revoked and l.starts_at <= t and (l.expires_at is null or l.expires_at > t);
  if unlimited then
    max_devices := null;
  end if;
  select l.plan into plan from public.licenses l
  where l.user_id = p_user and not l.revoked and l.starts_at <= t and (l.expires_at is null or l.expires_at > t)
  order by l.expires_at desc nulls first, l.starts_at desc
  limit 1;
end $$;

-- a new licence for an account (or for an email without an account yet); a time-limited
-- one starts where the current licence time ends
create or replace function private.add_license(p_user uuid, p_email text, p_plan text, p_plan_id uuid,
  p_days int, p_max_devices int, p_source text, p_order uuid, p_note text)
returns public.licenses language plpgsql security definer set search_path = '' as $$
declare
  c record;
  st timestamptz := now();
  l public.licenses;
begin
  if p_user is not null and p_days is not null then
    select * into c from private.coverage(p_user);
    if c.active and not c.lifetime then
      st := greatest(now(), c.ends_at);
    end if;
  end if;
  insert into public.licenses (user_id, email, plan, plan_id, order_id, max_devices, starts_at, expires_at, source, note)
  values (p_user, lower(p_email), coalesce(nullif(trim(p_plan), ''), 'Lisensi'), p_plan_id, p_order, p_max_devices, st,
          case when p_days is not null then st + make_interval(days => p_days) end, p_source, nullif(trim(p_note), ''))
  returning * into l;
  return l;
end $$;

-- ------------------------------------------------------------------ for the app (edge function)

-- what this PC of this account may do now. kind 'license' (registers the PC within the
-- limit), 'trial' (starts the account's trial on its first PC), or 'none' with a reason:
-- blocked, device_limit (+ the PCs), expired, trial_used (this PC gave its trial to
-- another account), trial_over, no_trial, no_account
create or replace function public.license_claim(p_user uuid, p_device text, p_device_name text, p_version text)
returns jsonb language plpgsql security definer set search_path = '' as $$
declare
  s public.settings;
  prof public.profiles;
  c record;
  owner boolean;
  n int;
  tr public.account_trials;
  td public.trial_devices;
  last_end timestamptz;
  dname text := left(nullif(trim(p_device_name), ''), 80);
  ver text := left(nullif(trim(p_version), ''), 20);
begin
  if coalesce(p_device, '') !~ '^[0-9a-f]{32,64}$' then
    return jsonb_build_object('kind', 'none', 'reason', 'device');
  end if;
  select * into s from public.settings where id = 1;
  -- one claim at a time per account
  select * into prof from public.profiles where id = p_user for update;
  if not found then
    return jsonb_build_object('kind', 'none', 'reason', 'no_account');
  end if;
  if prof.blocked then
    return jsonb_build_object('kind', 'none', 'reason', 'blocked');
  end if;
  owner := private.is_admin_user(p_user);
  select * into c from private.coverage(p_user);
  if owner or c.active then
    if exists (select 1 from public.devices where user_id = p_user and device_id = p_device) then
      update public.devices
      set last_seen = now(), device_name = coalesce(dname, device_name), app_version = coalesce(ver, app_version)
      where user_id = p_user and device_id = p_device;
    else
      select count(*) into n from public.devices where user_id = p_user;
      if not owner and c.max_devices is not null and n >= c.max_devices then
        return jsonb_build_object('kind', 'none', 'reason', 'device_limit', 'max_devices', c.max_devices,
          'devices', (select coalesce(jsonb_agg(jsonb_build_object('id', d.id, 'name', d.device_name, 'last_seen', d.last_seen)
                                                order by d.last_seen desc), '[]'::jsonb)
                      from public.devices d where d.user_id = p_user));
      end if;
      insert into public.devices (user_id, device_id, device_name, app_version) values (p_user, p_device, dname, ver);
      perform private.log_as(p_user, 'device.add', coalesce(dname, p_device), null);
    end if;
    return jsonb_build_object('kind', 'license', 'owner', owner,
      'plan', case when owner then 'Pemilik' else c.plan end,
      'ends_at', case when owner or c.lifetime then null else c.ends_at end,
      'max_devices', case when owner then null else c.max_devices end,
      'offline_days', s.offline_days, 'email', prof.email, 'name', prof.full_name);
  end if;
  -- a licence that has ended
  select max(l.expires_at) into last_end from public.licenses l where l.user_id = p_user and not l.revoked;
  if last_end is not null then
    return jsonb_build_object('kind', 'none', 'reason', 'expired', 'ended_at', last_end);
  end if;
  -- the trial
  select * into tr from public.account_trials where user_id = p_user;
  select * into td from public.trial_devices where device_id = p_device;
  if tr.user_id is null then
    if td.device_id is not null then
      return jsonb_build_object('kind', 'none', 'reason', 'trial_used');
    end if;
    if s.trial_days = 0 then
      return jsonb_build_object('kind', 'none', 'reason', 'no_trial');
    end if;
    insert into public.trial_devices (device_id, device_name, app_version, user_id)
    values (p_device, dname, ver, p_user) on conflict (device_id) do nothing;
    if not found then
      return jsonb_build_object('kind', 'none', 'reason', 'trial_used');
    end if;
    insert into public.account_trials (user_id, ends_at)
    values (p_user, now() + make_interval(days => s.trial_days)) returning * into tr;
    perform private.log_as(p_user, 'trial.start', prof.email, jsonb_build_object('pc', dname, 'until', tr.ends_at));
  else
    -- an ended trial does not take another PC
    if tr.ends_at <= now() then
      return jsonb_build_object('kind', 'none', 'reason', 'trial_over', 'trial_end', tr.ends_at);
    end if;
    if td.device_id is null then
      insert into public.trial_devices (device_id, device_name, app_version, user_id)
      values (p_device, dname, ver, p_user) on conflict (device_id) do nothing;
      if not found then
        return jsonb_build_object('kind', 'none', 'reason', 'trial_used');
      end if;
    elsif td.user_id is distinct from p_user then
      return jsonb_build_object('kind', 'none', 'reason', 'trial_used');
    else
      update public.trial_devices
      set last_seen = now(), device_name = coalesce(dname, device_name), app_version = coalesce(ver, app_version)
      where device_id = p_device;
    end if;
  end if;
  return jsonb_build_object('kind', 'trial', 'trial_end', tr.ends_at, 'offline_days', s.offline_days,
    'email', prof.email, 'name', prof.full_name);
end $$;

-- signing out on a PC frees its place
create or replace function public.license_release(p_user uuid, p_device text) returns void
language sql security definer set search_path = '' as $$
  delete from public.devices where user_id = p_user and device_id = p_device
$$;

-- ------------------------------------------------------------------ for customers (website, app)

-- the signed-in account at a glance
create or replace function public.my_account() returns jsonb
language plpgsql stable security definer set search_path = '' as $$
declare
  u uuid := (select auth.uid());
  c record;
  tr public.account_trials;
  s public.settings;
  moves int;
begin
  if u is null then
    raise exception 'Belum masuk' using errcode = '28000';
  end if;
  select * into s from public.settings where id = 1;
  select * into c from private.coverage(u);
  select * into tr from public.account_trials where user_id = u;
  select count(*) into moves from public.device_removals
  where user_id = u and not by_admin and at > now() - interval '30 days';
  return jsonb_build_object(
    'admin', private.is_admin(),
    'active', c.active, 'lifetime', c.lifetime, 'ends_at', c.ends_at, 'max_devices', c.max_devices, 'plan', c.plan,
    'had_license', exists (select 1 from public.licenses where user_id = u and not revoked),
    'trial_ends_at', tr.ends_at,
    'device_moves', s.device_moves,
    'device_moves_left', greatest(s.device_moves - moves, 0));
end $$;

-- an order for a package; the price comes from the package, never from the browser
create or replace function public.create_order(p_plan uuid, p_note text default null) returns public.orders
language plpgsql security definer set search_path = '' as $$
declare
  u uuid := (select auth.uid());
  p public.plans;
  s public.settings;
  prof public.profiles;
  o public.orders;
  code int := 0;
  n int;
begin
  if u is null then
    raise exception 'Belum masuk' using errcode = '28000';
  end if;
  select * into prof from public.profiles where id = u for update;
  if not found or prof.blocked then
    raise exception 'Akun ini tidak bisa memesan. Hubungi admin.' using errcode = '42501';
  end if;
  select * into p from public.plans where id = p_plan and active;
  if not found or p.price <= 0 then
    raise exception 'Paket ini tidak tersedia' using errcode = 'P0002';
  end if;
  select * into s from public.settings where id = 1;
  update public.orders set status = 'expired' where user_id = u and status = 'pending' and expires_at < now();
  select count(*) into n from public.orders where user_id = u and status = 'pending';
  if n >= 3 then
    raise exception 'Masih ada 3 pesanan menunggu pembayaran. Selesaikan atau batalkan dulu.' using errcode = 'P0001';
  end if;
  if s.unique_code then
    code := 1 + floor(random() * 999)::int;
  end if;
  insert into public.orders (number, user_id, email, plan_id, plan_name, duration_days, max_devices, price,
                             unique_code, amount, customer_note, expires_at)
  values (private.next_order_number(), u, prof.email, p.id, p.name, p.duration_days, p.max_devices, p.price,
          code, p.price + code, left(nullif(trim(p_note), ''), 500), now() + make_interval(days => s.order_days))
  returning * into o;
  perform private.log('order.create', o.number, jsonb_build_object('plan', p.name, 'amount', o.amount));
  return o;
end $$;

create or replace function public.cancel_order(p_order uuid) returns void
language plpgsql security definer set search_path = '' as $$
declare
  o public.orders;
begin
  update public.orders set status = 'cancelled'
  where id = p_order and user_id = (select auth.uid()) and status = 'pending'
  returning * into o;
  if not found then
    raise exception 'Pesanan ini tidak bisa dibatalkan' using errcode = 'P0001';
  end if;
  perform private.log('order.cancel', o.number, null);
end $$;

-- the transfer receipt, uploaded to payment-proofs/<user>/<order>/...
create or replace function public.attach_proof(p_order uuid, p_path text) returns void
language plpgsql security definer set search_path = '' as $$
declare
  u uuid := (select auth.uid());
  o public.orders;
begin
  if p_path is null or p_path not like u::text || '/' || p_order::text || '/%' or length(p_path) > 300 then
    raise exception 'Lokasi file tidak sah' using errcode = '22023';
  end if;
  update public.orders set proof_path = p_path
  where id = p_order and user_id = u and status in ('pending', 'expired')
  returning * into o;
  if not found then
    raise exception 'Bukti tidak bisa ditambahkan ke pesanan ini' using errcode = 'P0001';
  end if;
  perform private.log('order.proof', o.number, null);
end $$;

-- remove a PC of the account (a customer: a few times per 30 days; an admin: any PC)
create or replace function public.remove_device(p_device uuid) returns void
language plpgsql security definer set search_path = '' as $$
declare
  u uuid := (select auth.uid());
  adm boolean := private.is_admin();
  d public.devices;
  s public.settings;
  moves int;
begin
  if u is null then
    raise exception 'Belum masuk' using errcode = '28000';
  end if;
  select * into d from public.devices where id = p_device for update;
  if not found or (d.user_id <> u and not adm) then
    raise exception 'PC tidak ditemukan' using errcode = 'P0002';
  end if;
  if not adm then
    select * into s from public.settings where id = 1;
    select count(*) into moves from public.device_removals
    where user_id = u and not by_admin and at > now() - interval '30 days';
    if moves >= s.device_moves then
      raise exception 'Batas mengeluarkan PC (% kali per 30 hari) sudah tercapai. Hubungi admin.', s.device_moves
        using errcode = 'P0001';
    end if;
  end if;
  delete from public.devices where id = p_device;
  insert into public.device_removals (user_id, device_id, device_name, by_admin) values (d.user_id, d.device_id, d.device_name, adm);
  perform private.log('device.remove', coalesce(d.device_name, d.device_id), jsonb_build_object('user', d.user_id));
end $$;

-- ------------------------------------------------------------------ for admins (dashboard)

-- paid: the licence is made (its time starts where the current licence time ends)
create or replace function public.admin_confirm_order(p_order uuid, p_note text default null) returns public.licenses
language plpgsql security definer set search_path = '' as $$
declare
  o public.orders;
  l public.licenses;
begin
  perform private.require_admin();
  select * into o from public.orders where id = p_order for update;
  if not found then
    raise exception 'Pesanan tidak ditemukan' using errcode = 'P0002';
  end if;
  if o.status not in ('pending', 'expired') then
    raise exception 'Pesanan ini berstatus %, tidak bisa dikonfirmasi', o.status using errcode = 'P0001';
  end if;
  if o.user_id is null then
    raise exception 'Akun pemesan sudah dihapus' using errcode = 'P0001';
  end if;
  l := private.add_license(o.user_id, o.email, o.plan_name, o.plan_id, o.duration_days, o.max_devices, 'order', o.id, null);
  update public.orders
  set status = 'paid', paid_at = now(), license_id = l.id,
      confirmed_by = (select email from auth.users where id = (select auth.uid())),
      admin_note = coalesce(left(nullif(trim(p_note), ''), 500), admin_note)
  where id = o.id;
  perform private.log('order.paid', o.number, jsonb_build_object('amount', o.amount, 'email', o.email, 'plan', o.plan_name));
  return l;
end $$;

-- cancel an unpaid order, reopen it, or refund a paid one (its licence is turned off)
create or replace function public.admin_set_order_status(p_order uuid, p_status text, p_note text default null) returns void
language plpgsql security definer set search_path = '' as $$
declare
  o public.orders;
  s public.settings;
begin
  perform private.require_admin();
  select * into o from public.orders where id = p_order for update;
  if not found then
    raise exception 'Pesanan tidak ditemukan' using errcode = 'P0002';
  end if;
  if p_status = 'cancelled' and o.status in ('pending', 'expired') then
    update public.orders set status = 'cancelled' where id = o.id;
  elsif p_status = 'pending' and o.status in ('cancelled', 'expired') then
    select * into s from public.settings where id = 1;
    update public.orders set status = 'pending', expires_at = now() + make_interval(days => s.order_days) where id = o.id;
  elsif p_status = 'refunded' and o.status = 'paid' then
    update public.orders set status = 'refunded' where id = o.id;
    update public.licenses set revoked = true where id = o.license_id;
  else
    raise exception 'Status % tidak bisa diubah ke %', o.status, p_status using errcode = 'P0001';
  end if;
  if nullif(trim(p_note), '') is not null then
    update public.orders set admin_note = left(trim(p_note), 500) where id = o.id;
  end if;
  perform private.log('order.' || p_status, o.number, case when p_note is not null then jsonb_build_object('note', p_note) end);
end $$;

-- a licence by hand (a gift, a sale outside the website); for an email without an account
-- it waits for the first sign-in with that email
create or replace function public.admin_grant_license(p_email text, p_plan text, p_days int, p_max_devices int,
  p_note text default null, p_plan_id uuid default null) returns public.licenses
language plpgsql security definer set search_path = '' as $$
declare
  e text := lower(trim(p_email));
  uid uuid;
  l public.licenses;
begin
  perform private.require_admin();
  if e !~ '^[^@\s]+@[^@\s]+\.[^@\s]+$' then
    raise exception 'Email tidak sah' using errcode = '22023';
  end if;
  if p_days is not null and (p_days < 1 or p_days > 36500) then
    raise exception 'Lama lisensi tidak sah' using errcode = '22023';
  end if;
  if p_max_devices is not null and (p_max_devices < 1 or p_max_devices > 1000) then
    raise exception 'Jumlah PC tidak sah' using errcode = '22023';
  end if;
  select id into uid from public.profiles where email = e;
  l := private.add_license(uid, e, p_plan, p_plan_id, p_days, p_max_devices, 'admin', null, p_note);
  perform private.log('license.grant', e, jsonb_build_object('plan', l.plan, 'until', l.expires_at, 'pcs', l.max_devices));
  return l;
end $$;

create or replace function public.admin_extend_trial(p_user uuid, p_days int) returns timestamptz
language plpgsql security definer set search_path = '' as $$
declare
  t timestamptz;
begin
  perform private.require_admin();
  if p_days is null or p_days < 1 or p_days > 365 then
    raise exception 'Jumlah hari tidak sah' using errcode = '22023';
  end if;
  insert into public.account_trials (user_id, ends_at) values (p_user, now() + make_interval(days => p_days))
  on conflict (user_id) do update set ends_at = greatest(public.account_trials.ends_at, now()) + make_interval(days => p_days)
  returning ends_at into t;
  perform private.log('trial.extend', (select email from public.profiles where id = p_user), jsonb_build_object('days', p_days, 'until', t));
  return t;
end $$;

create or replace function public.admin_set_blocked(p_user uuid, p_blocked boolean) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform private.require_admin();
  if p_user = (select auth.uid()) then
    raise exception 'Tidak bisa memblokir akun sendiri' using errcode = 'P0001';
  end if;
  update public.profiles set blocked = p_blocked where id = p_user;
  if not found then
    raise exception 'Pengguna tidak ditemukan' using errcode = 'P0002';
  end if;
end $$;

-- the numbers on the dashboard
create or replace function public.admin_stats() returns jsonb
language plpgsql stable security definer set search_path = '' as $$
declare
  t timestamptz := now();
  month_start timestamptz := date_trunc('month', now() at time zone 'Asia/Jakarta') at time zone 'Asia/Jakarta';
begin
  perform private.require_admin();
  return jsonb_build_object(
    'users', (select count(*) from public.profiles),
    'users_30d', (select count(*) from public.profiles where created_at > t - interval '30 days'),
    'licensed', (select count(distinct l.user_id) from public.licenses l
                 where l.user_id is not null and not l.revoked and l.starts_at <= t and (l.expires_at is null or l.expires_at > t)),
    'trials', (select count(*) from public.account_trials a where a.ends_at > t
               and not exists (select 1 from public.licenses l where l.user_id = a.user_id and not l.revoked
                               and l.starts_at <= t and (l.expires_at is null or l.expires_at > t))),
    'expiring_14d', (select count(distinct l.user_id) from public.licenses l
                     where l.user_id is not null and not l.revoked and l.expires_at > t and l.expires_at < t + interval '14 days'
                     and not exists (select 1 from public.licenses m where m.user_id = l.user_id and not m.revoked
                                     and (m.expires_at is null or m.expires_at > l.expires_at))),
    'orders_pending', (select count(*) from public.orders where status = 'pending' and (expires_at is null or expires_at > t)),
    'proofs_waiting', (select count(*) from public.orders where status = 'pending' and proof_path is not null),
    'revenue_month', (select coalesce(sum(amount), 0) from public.orders where status = 'paid' and paid_at >= month_start),
    'revenue_total', (select coalesce(sum(amount), 0) from public.orders where status = 'paid'),
    'devices', (select count(*) from public.devices),
    'by_month', (select coalesce(jsonb_agg(jsonb_build_object('month', to_char(m, 'YYYY-MM'), 'revenue', coalesce(r.revenue, 0), 'orders', coalesce(r.n, 0)) order by m), '[]'::jsonb)
                 from generate_series(date_trunc('month', now() at time zone 'Asia/Jakarta') - interval '5 months',
                                      date_trunc('month', now() at time zone 'Asia/Jakarta'), interval '1 month') m
                 left join (select date_trunc('month', paid_at at time zone 'Asia/Jakarta') mm, sum(amount) revenue, count(*) n
                            from public.orders where status = 'paid' group by 1) r on r.mm = m)
  );
end $$;

-- the user list with each account's state
create or replace function public.admin_users(p_search text default '', p_limit int default 50, p_offset int default 0)
returns table (id uuid, email text, full_name text, business_name text, phone text, avatar_url text, blocked boolean,
               created_at timestamptz, admin boolean, active boolean, lifetime boolean, ends_at timestamptz, plan text,
               max_devices int, trial_ends_at timestamptz, devices bigint, last_seen timestamptz, orders_pending bigint,
               total bigint)
language plpgsql stable security definer set search_path = '' as $$
#variable_conflict use_column
declare
  q text := '%' || lower(trim(coalesce(p_search, ''))) || '%';
begin
  perform private.require_admin();
  return query
  select p.id, p.email, p.full_name, p.business_name, p.phone, p.avatar_url, p.blocked, p.created_at,
         private.is_admin_user(p.id), c.active, c.lifetime, c.ends_at, c.plan, c.max_devices, t.ends_at,
         (select count(*) from public.devices d where d.user_id = p.id),
         (select max(x.seen) from (select max(d.last_seen) seen from public.devices d where d.user_id = p.id
                                   union all select max(td.last_seen) from public.trial_devices td where td.user_id = p.id) x),
         (select count(*) from public.orders o where o.user_id = p.id and o.status = 'pending'),
         count(*) over ()
  from public.profiles p
  left join lateral private.coverage(p.id) c on true
  left join public.account_trials t on t.user_id = p.id
  where lower(p.email) like q or lower(coalesce(p.full_name, '')) like q or lower(coalesce(p.business_name, '')) like q
        or coalesce(p.phone, '') like q
  order by p.created_at desc
  limit least(greatest(p_limit, 1), 200) offset greatest(p_offset, 0);
end $$;

-- admins: the email list (confirmed accounts with these emails are admins)
create or replace function public.admin_list_admins() returns setof text
language plpgsql stable security definer set search_path = '' as $$
begin
  perform private.require_admin();
  return query select email from private.admin_emails order by email;
end $$;

create or replace function public.admin_add_admin(p_email text) returns void
language plpgsql security definer set search_path = '' as $$
declare
  e text := lower(trim(p_email));
begin
  perform private.require_admin();
  if e !~ '^[^@\s]+@[^@\s]+\.[^@\s]+$' then
    raise exception 'Email tidak sah' using errcode = '22023';
  end if;
  insert into private.admin_emails (email) values (e) on conflict do nothing;
  perform private.log('admin.add', e, null);
end $$;

create or replace function public.admin_remove_admin(p_email text) returns void
language plpgsql security definer set search_path = '' as $$
declare
  e text := lower(trim(p_email));
begin
  perform private.require_admin();
  if e = (select lower(email) from auth.users where id = (select auth.uid())) then
    raise exception 'Tidak bisa menghapus email admin sendiri' using errcode = 'P0001';
  end if;
  delete from private.admin_emails where email = e;
  perform private.log('admin.remove', e, null);
end $$;

-- ------------------------------------------------------------------ transfer receipts

insert into storage.buckets (id, name, public, file_size_limit, allowed_mime_types)
values ('payment-proofs', 'payment-proofs', false, 5242880, array['image/png', 'image/jpeg', 'image/webp', 'application/pdf'])
on conflict (id) do nothing;

create policy "payment proofs: own upload" on storage.objects for insert to authenticated
  with check (bucket_id = 'payment-proofs' and (storage.foldername(name))[1] = (select auth.uid())::text);
create policy "payment proofs: own or admin read" on storage.objects for select to authenticated
  using (bucket_id = 'payment-proofs'
         and ((storage.foldername(name))[1] = (select auth.uid())::text or (select private.is_admin())));

-- ------------------------------------------------------------------ who may call what

revoke all on function public.license_claim(uuid, text, text, text) from public, anon, authenticated;
revoke all on function public.license_release(uuid, text) from public, anon, authenticated;
grant execute on function public.license_claim(uuid, text, text, text) to service_role;
grant execute on function public.license_release(uuid, text) to service_role;

revoke all on function public.my_account() from public, anon;
revoke all on function public.create_order(uuid, text) from public, anon;
revoke all on function public.cancel_order(uuid) from public, anon;
revoke all on function public.attach_proof(uuid, text) from public, anon;
revoke all on function public.remove_device(uuid) from public, anon;
revoke all on function public.admin_confirm_order(uuid, text) from public, anon;
revoke all on function public.admin_set_order_status(uuid, text, text) from public, anon;
revoke all on function public.admin_grant_license(text, text, int, int, text, uuid) from public, anon;
revoke all on function public.admin_extend_trial(uuid, int) from public, anon;
revoke all on function public.admin_set_blocked(uuid, boolean) from public, anon;
revoke all on function public.admin_stats() from public, anon;
revoke all on function public.admin_users(text, int, int) from public, anon;
revoke all on function public.admin_list_admins() from public, anon;
revoke all on function public.admin_add_admin(text) from public, anon;
revoke all on function public.admin_remove_admin(text) from public, anon;
grant execute on function public.my_account(), public.create_order(uuid, text), public.cancel_order(uuid),
  public.attach_proof(uuid, text), public.remove_device(uuid), public.admin_confirm_order(uuid, text),
  public.admin_set_order_status(uuid, text, text), public.admin_grant_license(text, text, int, int, text, uuid),
  public.admin_extend_trial(uuid, int), public.admin_set_blocked(uuid, boolean), public.admin_stats(),
  public.admin_users(text, int, int), public.admin_list_admins(), public.admin_add_admin(text),
  public.admin_remove_admin(text) to authenticated;

revoke all on function private.is_admin_user(uuid) from public, anon, authenticated;
revoke all on function private.coverage(uuid) from public, anon, authenticated;
revoke all on function private.add_license(uuid, text, text, uuid, int, int, text, uuid, text) from public, anon, authenticated;
revoke all on function private.log_as(uuid, text, text, jsonb) from public, anon, authenticated;
revoke all on function private.log(text, text, jsonb) from public, anon, authenticated;
revoke all on function private.next_order_number() from public, anon, authenticated;
revoke all on function private.require_admin() from public, anon, authenticated;
revoke all on function private.request_role() from public, anon, authenticated;
-- row level security calls it as the signed-in user
revoke all on function private.is_admin() from public, anon;
grant execute on function private.is_admin() to authenticated;
revoke usage, select on sequence public.order_number_seq from anon, authenticated;
