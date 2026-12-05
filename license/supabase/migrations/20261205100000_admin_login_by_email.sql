-- Admin page login: an admin is a signed-in user whose CONFIRMED email is listed in
-- private.admin_emails (filled by hand, not in this repo:
--   insert into private.admin_emails values ('you@example.com');).
-- Anyone may make an account, only listed emails see or change anything.
create table if not exists private.admin_emails (
  email text primary key check (email = lower(email))
);
alter table private.admin_emails enable row level security;
revoke all on private.admin_emails from public, anon, authenticated;

create or replace function private.is_admin() returns boolean
language sql stable security definer set search_path = '' as $$
  select exists (
    select 1 from auth.users u join private.admin_emails a on a.email = lower(u.email)
    where u.id = (select auth.uid()) and u.email_confirmed_at is not null
  )
$$;
revoke execute on function private.is_admin() from public, anon;
grant execute on function private.is_admin() to authenticated;

-- for the admin page: "this account is not an admin"
create or replace function public.am_i_admin() returns boolean
language sql stable security invoker set search_path = '' as $$
  select private.is_admin()
$$;
revoke execute on function public.am_i_admin() from public, anon;
grant execute on function public.am_i_admin() to authenticated;

-- the old admins table (by user id) is replaced by the email list
drop table if exists public.admins;
