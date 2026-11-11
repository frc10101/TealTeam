-- The offline machinery that was removed on 2026-11-09 (docs/plan/SIMPLIFY_PLAN.md)
-- leaves these tables with nothing that reads or writes them:
--
--   sync_state, bundle_imports   upstream bundles pushed from a browser
--   token_key, token_epochs      offline sign-in tokens
--   refused_entries              forms a device pushed late and the server refused
--   handoff_scans                the QR handoff's audit record
--
-- A save now goes through the ordinary form with the ordinary session, and
-- "sign out everywhere" deletes the person's sessions.
DROP TABLE IF EXISTS bundle_imports;
DROP TABLE IF EXISTS sync_state;
DROP TABLE IF EXISTS handoff_scans;
DROP TABLE IF EXISTS refused_entries;
DROP TABLE IF EXISTS token_epochs;
DROP TABLE IF EXISTS token_key;
