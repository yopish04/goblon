# StudioZea licence server

**On hold: the app does not use licences yet** (the app side was taken out again, commit
"Licence on hold"; reverting that commit brings it back: licence check in Rust, licence
window, owner licence manager, locked exports after the trial).

Supabase project `studiozea-lisensi` (ref `oepnwjjjzmvfxfyirrpc`).

- `supabase/migrations/`: tables `licenses`, `activations`, `trials`, `admins` (RLS on,
  the app never reads them directly) and the Ed25519 signing seed in the vault
  (`license_signing_seed`, readable by the service role only; made on the server, never in
  this repo).
- `supabase/functions/license/`: the edge function the app calls (`verify_jwt` off, it does
  its own checks). Actions: `trial`, `activate`, `check`, `deactivate`, `pubkey`, and
  `admin_list` / `admin_create` / `admin_update` / `admin_free` for an owner licence key on
  a PC activated on it (the "Kelola lisensi" window in the app).

Admin web page: `admin/index.html` in the public repo yopish04/studiozea-update (GitHub
Pages). Login with Supabase Auth (email + password); only a signed-in account whose
confirmed email is in `private.admin_emails` sees or changes licences (row level security).
Add an admin by hand in the SQL editor: `insert into private.admin_emails values ('...');`
(emails are not kept in this repo).

The app (`app/src-tauri/src/license.rs`) has the public key built in and accepts a token
only when its signature and PC id are right. Rules:

- first start: 14 day trial per PC (the server keeps the start, a reinstall does not reset it)
- after the trial / when a licence ends: exports are locked, editing still works
- a licence: `plan` lifetime / annual (`expires_at`), `max_devices` PCs (null = any number)
- the app checks the licence online once a day; offline it keeps working until 30 days
  after the last check

Never commit licence keys (the owner key included).
