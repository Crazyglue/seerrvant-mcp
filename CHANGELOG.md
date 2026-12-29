# Changelog

What changed in each version. See [Releasing](AGENTS.md#releasing) for how versions are numbered.

## 0.2.2

- AI apps are better at knowing when to use the server: tool descriptions now use the words people ask with, like Plex, add, download, or "did my request go through?".

## 0.2.1

- Fix the Gemini app being refused at sign-in when its redirect address includes the name of your server.

## 0.2.0

- Other AI apps can sign in, not only Claude. ChatGPT, the Gemini app, Cursor, VS Code and apps on your own computer are allowed without setup. Only Claude has been tested so far.
- New optional setting `ALLOWED_REDIRECT_URIS`, to allow any other app.
- The sign-in page shows which app is asking.

## 0.1.0

The first public release.

- Sign in with Plex or a local Seerr account. Everyone acts as themselves, with their own permissions and quotas.
- Search for movies and TV shows, read about them, and check whether they can be requested.
- Request up to 20 movies or shows in one call. Large requests ask for confirmation first.
- List, approve, decline and delete requests, as far as Seerr allows.
- See the Radarr and Sonarr servers, with their quality profiles, folders and tags.
- Docker images for x86 and ARM.
