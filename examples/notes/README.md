# notes example

A minimal muSnuS input module that stores notes in a variable. Copy this
folder into its own git repository, install it by URL, and it works like any
other module.

## Files

- `manifest.json` — name, entrypoint, build command, and function metadata.
- `main.py` — the module; uses `sdk/python/musns.py` (`musns.run()`).
- `test.sh` — runs the module against a tiny mock API.

## Test

```sh
bash test.sh
```

## Install

From a community server, an admin (or any user when
`module_install = "any_user"`) can install it by URL:

```sh
curl -X POST http://127.0.0.1:8787/api/modules/install \
  -H "Authorization: Bearer <key>" \
  -H "Content-Type: application/json" \
  -d '{"url":"https://github.com/<you>/notes"}'
```

The manifest above is the contract: the server starts `main.py` with one JSON
request on stdin and reads one JSON response on stdout. Keep stdout for the
response; logs go to stderr.