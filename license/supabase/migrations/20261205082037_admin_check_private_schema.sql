create schema if not exists private;
grant usage on schema private to authenticated;
create or replace function private.is_admin() returns boolean
language sql stable security definer set search_path = '' as $$
  select exists (select 1 from public.admins where user_id = (select auth.uid()))
$$;
revoke execute on function private.is_admin() from public, anon;
grant execute on function private.is_admin() to authenticated;

drop policy "admins manage licences" on public.licenses;
drop policy "admins manage activations" on public.activations;
drop policy "admins see trials" on public.trials;
create policy "admins manage licences" on public.licenses for all to authenticated using ((select private.is_admin())) with check ((select private.is_admin()));
create policy "admins manage activations" on public.activations for all to authenticated using ((select private.is_admin())) with check ((select private.is_admin()));
create policy "admins see trials" on public.trials for all to authenticated using ((select private.is_admin())) with check ((select private.is_admin()));
drop function public.is_admin();
