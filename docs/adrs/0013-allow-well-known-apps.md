# 13. Allow well-known apps, and let the owner add more

**Status:** Accepted, 2026-12-25. Replaces the redirect addresses in [ADR 5](0005-fixed-public-client.md). Extended by [ADR 14](0014-allow-the-gemini-app.md), for the Gemini app.

## Context

The MCP side of this server is standard, but sign-in only returned to Claude, so other apps couldn't connect. The list of addresses still has to be short: anyone can register, and whoever controls an allowed address can receive sign-in codes.

## Decision

These work without setup:

| App | Redirect address | Published in |
|---|---|---|
| Claude | `https://claude.ai/api/mcp/auth_callback` | [Claude's connector docs](https://claude.com/docs/connectors/building/authentication) |
| ChatGPT | `https://chatgpt.com/connector_platform_oauth_redirect` | [OpenAI's authentication docs](https://developers.openai.com/plugins/build/auth) |
| Cursor on the web | `https://www.cursor.com/agents/mcp/oauth/callback` | [Cursor's MCP docs](https://cursor.com/docs/mcp) |
| VS Code | `https://vscode.dev/redirect` | [VS Code's client metadata](https://vscode.dev/oauth/client-metadata.json) |
| VS Code Insiders | `https://insiders.vscode.dev/redirect` | [VS Code Insiders' client metadata](https://insiders.vscode.dev/oauth/client-metadata.json) |
| Apps on the user's computer | `http://localhost` or `http://127.0.0.1`, any port, plain path | |

A plain path has only letters, digits, `/`, `-`, `_` and `.`. An address with anything else, such as a query (`?x=1`), is refused.

A new built-in address must be published by the app's own maker.

The owner can add exact addresses in `ALLOWED_REDIRECT_URIS`: `https`, or another scheme, meant for apps with their own, such as `cursor://`. Plain `http` and schemes that browsers handle themselves, such as `javascript` and `file`, are refused. Other schemes aren't checked, so the owner has to know which app opens them. The server doesn't start if an address is invalid.

Registration keeps the allowed addresses and drops the others, because some apps register several at once.

The sign-in page names a built-in app. For any other, it warns people to continue only if they started the sign-in themselves.

## Alternatives

- **Accept any address and rely on the sign-in page.** One careless click would give an attacker someone's Seerr session.
- **Wildcards.** They are easy to get wrong, and one mistake allows an attacker's address.
- **Other localhost paths only in the setting.** Most desktop apps would then need setup, for little gain: any app on the computer could already use `/callback`.

## Consequences

- We trust each built-in app to give a code only to the person who started the sign-in.
- If an app changes its address, it stops working until this server is updated or the owner lists the new one.
- ChatGPT uses this fixed address only because our replies name the server that sent them (`iss`). Removing that would break it.
- Being on the list doesn't mean an app has been tested.
