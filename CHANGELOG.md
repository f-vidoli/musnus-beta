# Changelog

## 0.2.0

- Community settings in `custom/settings.toml` with validation, `/api/config`,
  and CLI/environment overrides.
- `custom/` overrides for modules, `style.css`, and bot personality replies;
  configurable location.
- Editable site text in `data/modules/site/i18n/en.json`, with branding
  (name, logo, accent) applied from `/api/config`.
- `musns-server init` for new setups (settings, admin, optional bot token).
- Admin-only module installation by default (`module_install = "admin"`);
  `"any_user"` for trusted networks.
- `examples/notes`, a copyable module with a test.
- Docker image and `init` documentation.

## 0.1.0

- Initial public release of muSnuS.