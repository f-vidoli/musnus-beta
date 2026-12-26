# Bot / module UI model

Modules expose a manifest (`manifest.json`). The bot (and future web renderer) turns it into a dialog.

## Levels (pick one)

1. **Conversation (custom logic)** — module handles the dialog.
   - `ui.mode = "conversation"`, `ui.handler = "<function>"`
   - Bot calls handler with `{"event":"message","text":"...","state":{...}}`.
   - Handler returns `{"reply":"...", "done":false, "state":{...}, "options":[{"label":"A","value":"a"}]}`.
   - Use when you need branching/validation beyond a form.

2. **Abstract UI (JSON, no custom dialog code)** — module declares actions/fields.
   - `ui.summary`, `ui.actions[]` with `id/function/label/description/fields[]`.
   - Field: `name,label,type,prompt,required,options[{value,label}]`.
   - Bot asks questions step-by-step and renders Telegram inline buttons for options/booleans.

3. **Just functions (least info)** — only `functions[]` + `params[]`.
   - Server/bot auto-derive the dialog (labels/prompts from names/descriptions, bools become Yes/No buttons).

## Bot behavior
- Typing a module name (or `/start <module>`, `/<module>`) always shows description + action buttons.
- Picking an action asks for missing args one by one; options show as Telegram inline buttons.
- `/call <module> <fn> {"k":"v"}` or `k=v` stays as one-shot.
- Level 1 modules receive raw messages and may return `options` for buttons.

Telegram features used: commands, inline keyboard buttons (`callback_query`), long-poll `getUpdates`. (Can be extended with reply keyboards / BotFather menu later.)
