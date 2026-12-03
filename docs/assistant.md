# The Assistant (ChatGPT and Claude)

Craft Docs, Craft Sheets and Craft Slides on the web have an **Assistant**: a pane beside the
document where you chat with ChatGPT or Claude about the open file and ask it to change it, as
Microsoft 365 does with Copilot. It is at the end of the **Home** tab.

The desktop apps don't have it; agents there use the MCP server ([mcp.md](mcp.md)).

## Your key, your browser

The Assistant uses your own API key:

- ChatGPT: an OpenAI key from [platform.openai.com/api-keys](https://platform.openai.com/api-keys).
- Claude: an Anthropic key from [console.anthropic.com/settings/keys](https://console.anthropic.com/settings/keys).

Open the Assistant, choose ChatGPT or Claude, paste the key and pick a model (the list is the
provider's own; you can type any model name). The key is kept in this browser only
(`localStorage`, under `craft-assistant`), shared by the three apps on the same site. It is sent
only to the provider you chose, straight from the page: never to the relay, the document, the
host page or the logs, and it is blanked out of any error the provider sends back. Your requests
are billed to your account with that provider.

## What it can do

Ask in your own words, or click a quick action on an empty chat:

| App | Quick actions |
|---|---|
| Craft Docs | Rewrite, Make it shorter, Summarize, Draft |
| Craft Sheets | Explain this formula, Write a formula, Analyze this data, Chart this |
| Craft Slides | Create a deck, Rewrite this slide, Add speaker notes, Summarize the deck |

What you have selected goes with your question. The model works through the same tools external
agents use: it reads the document, plans longer jobs (you see the plan), asks you when the request
is unclear, makes the changes and checks them. Replies stream in as they are written. **Stop**
ends a request; **New chat** forgets the conversation.

## What it may not do

Whatever the model sends, the app enforces:

- **Read before edit.** Edits are refused until the model has read the document in this request.
- **Permission before removing content.** Deleting paragraphs, pictures or more than a little
  text (Docs), deleting a sheet, a chart or an object, or emptying 20 filled cells or more
  (Sheets), deleting slides, shapes with content or much text (Slides) pauses with
  **Allow once**, **Allow for this request** or **Deny**.
- **Docs: fonts and colours** (font, size, colour, highlighting, theme) also ask first, and with
  text selected the model may change only the selected paragraphs.
- **Only the open document.** No opening, saving, exporting, other documents or windows, files
  or media from this computer, undo, macros, protection or the slide show.
- **Your role.** In a document you may only view or comment on, the Assistant can read and answer
  but not edit.
- A request stops after 25 model turns.

## Undo and co-editing

A whole request is **one Undo step**. If you edit while the Assistant works, your edit stays a
step of its own.

In Craft Docs every edit the Assistant makes is a **tracked change** you can accept or reject. In
a document of your own it is by "Claude (model)" or "ChatGPT (model)". In a shared document every
copy names an edit's sender (the relay sees to that, so nobody can edit as someone else): the
Assistant's edits are your own suggestions there, made in your Suggesting mode, and the
document's Track Changes setting, which is everyone's, stays as it is. In a shared workbook or
presentation the Assistant's edits reach everyone as yours, and Undo takes them back command by
command.

## For page authors and scripts

`ui.assistant` is a command in all three apps (the JavaScript API's `run`, the control channel):

```js
await editor.run('ui.assistant', { open: true });          // open the pane (no params: toggle)
await editor.run('ui.assistant', { ask: 'Summarize this' }); // ask (needs a key in this browser)
await editor.run('ui.assistant', { stop: true });           // stop; { clear: true }: new chat
```

It answers `{open, busy, pending, log}`: the conversation as the pane shows it, never the
settings or the key. A page that sets a `Content-Security-Policy` must allow `connect-src`
`https://api.openai.com` and `https://api.anthropic.com` for the Assistant to work.

## Code

`crates/assistant` (`craft-assistant`): the providers, the streamed wire formats, the agent loop
over any app (`Workspace`), the pane and the browser transport. Each app adds a workspace with its
tools and rules: `crates/ui-egui/src/assistant`, `sheets/crates/ui-egui/src/assistant`,
`slides/crates/ui-egui/src/assistant`. Based on WordCraft PR #815 by PabloRaka.
