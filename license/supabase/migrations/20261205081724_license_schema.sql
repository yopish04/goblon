create extension if not exists pgcrypto with schema extensions;

-- a licence key: SZ-XXXX-XXXX-XXXX-XXXX (Crockford base32, no I L O U)
create or replace function public.new_license_key() returns text
language plpgsql volatile set search_path = '' as $$
declare
  alphabet constant text := '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
  b bytea := extensions.gen_random_bytes(16);
  k text := 'SZ';
  i int;
begin
  for i in 0..15 loop
    if i % 4 = 0 then k := k || '-'; end if;
    k := k || substr(alphabet, (get_byte(b, i) % 32) + 1, 1);
  end loop;
  return k;
end $$;

create table public.licenses (
  id uuid primary key default gen_random_uuid(),
  key text not null unique default public.new_license_key(),
  name text not null,
  contact text,
  plan text not null default 'lifetime' check (plan in ('owner', 'lifetime', 'annual')),
  -- null = any number of PCs
  max_devices int default 1 check (max_devices is null or max_devices > 0),
  -- null = never
  expires_at timestamptz,
  revoked boolean not null default false,
  note text,
  created_at timestamptz not null default now()
);

create table public.activations (
  id uuid primary key default gen_random_uuid(),
  license_id uuid not null references public.licenses(id) on delete cascade,
  device_id text not null,
  device_name text,
  app_version text,
  first_seen timestamptz not null default now(),
  last_seen timestamptz not null default now(),
  unique (license_id, device_id)
);
create index activations_license_idx on public.activations(license_id);

create table public.trials (
  device_id text primary key,
  device_name text,
  app_version text,
  started_at timestamptz not null default now(),
  last_seen timestamptz not null default now()
);

create table public.admins (
  user_id uuid primary key references auth.users(id) on delete cascade
);

alter table public.licenses enable row level security;
alter table public.activations enable row level security;
alter table public.trials enable row level security;
alter table public.admins enable row level security;

create or replace function public.is_admin() returns boolean
language sql stable security definer set search_path = '' as $$
  select exists (select 1 from public.admins where user_id = (select auth.uid()))
$$;
revoke execute on function public.is_admin() from public, anon;
grant execute on function public.is_admin() to authenticated;
revoke execute on function public.new_license_key() from public, anon;
grant execute on function public.new_license_key() to authenticated, service_role;

-- the admin page (signed in, listed in admins) manages everything; the app never
-- reads these tables, it talks to the "license" edge function only
create policy "admins manage licences" on public.licenses for all to authenticated using ((select public.is_admin())) with check ((select public.is_admin()));
create policy "admins manage activations" on public.activations for all to authenticated using ((select public.is_admin())) with check ((select public.is_admin()));
create policy "admins see trials" on public.trials for all to authenticated using ((select public.is_admin())) with check ((select public.is_admin()));
create policy "a user sees whether they are an admin" on public.admins for select to authenticated using (user_id = (select auth.uid()));

-- the signing key of licence tokens: in the vault, readable by the edge function only
create or replace function public.license_signing_seed() returns text
language sql stable security definer set search_path = '' as $$
  select decrypted_secret from vault.decrypted_secrets where name = 'license_signing_seed' limit 1
$$;
revoke execute on function public.license_signing_seed() from public, anon, authenticated;
grant execute on function public.license_signing_seed() to service_role;

-- a new random seed, made on the server (its value is never in this repo)
select vault.create_secret(encode(extensions.gen_random_bytes(32), 'base64'), 'license_signing_seed', 'Ed25519 seed of the StudioZea licence tokens');
