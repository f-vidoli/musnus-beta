# Upgrading muSnuS

## Module installation is admin-only by default

Previously any valid API key could install a module. From this version on,
`module_install` defaults to `"admin"`, so installing or replacing a module
requires an admin-scoped key. Existing setups that relied on the old behavior
must add this to `custom/settings.toml` (and restart):

```toml
module_install = "any_user"
```

Only use `"any_user"` on a trusted network: installing a module runs its build
and later its code on the server.

## Settings and custom folder

- `custom/settings.toml` is optional; without it the defaults apply. Unknown
  keys and invalid values stop startup with a clear message.
- `custom/` holds overrides: `modules/`, `style.css`, `bot/personality.json`,
  and future frontends. It is never written by updates. Set its location with
  `--custom-dir` or `MUSNS_CUSTOM_DIR`.
- The bot merges `custom/bot/personality.json` over the built-in replies, so
  partial overrides are supported.

## Init and upgrades

`musns-server init` writes the settings and creates the admin account. Run it
once on a new setup; on an existing setup use `--force` only after confirming
you want to overwrite the settings/admin.

Keep `data/` and `custom/` in persistent volumes when running in a container.
Installing/updating a module replaces its directory and database row; module
state for puppets and subscriptions is keyed by the module id and is preserved
by an in-place update.