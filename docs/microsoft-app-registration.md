# Microsoft app registration for RunDrive

This is maintainer documentation for the registration that ships with RunDrive.
End users do not register an app or configure a client id.

RunDrive uses **Microsoft Graph v1.0** with delegated permissions and a public desktop client. It does **not** need a client secret.

## 1. Prerequisite: an Entra tenant

A personal Microsoft account (outlook.com / hotmail.com / live.com) can sign in, but it cannot by itself host an app registration. You need a Microsoft Entra tenant.

If you already have a work/school tenant, use it. Otherwise, the practical free paths are:

- create an Azure free account (it creates an Entra tenant; app registration is free);
- or start a Microsoft 365 Business Basic trial and cancel before billing.

Community reports indicate the Microsoft 365 Developer Program sandbox is no longer reliably available to individuals. Do not depend on it as the only path.

The app registration itself has no charge. Creating a tenant may require a phone number, address, and credit card for identity verification.

## 2. Create the app registration

1. Open <https://entra.microsoft.com/> (or the Azure portal → Microsoft Entra ID → App registrations).
2. Select **New registration**.
3. Name: `RunDrive`.
4. Supported account types: **Personal Microsoft accounts only**.
   - If you later want work/school accounts, choose “Accounts in any organizational directory and personal Microsoft accounts”. That is outside the current MVP.
5. Leave Redirect URI empty for now; add it in the next step.
6. Select **Register**.
7. Copy the **Application (client) ID**. This is the `client_id`.

## 3. Add the desktop redirect URI

1. Open **Authentication**.
2. **Add a platform** → **Mobile and desktop applications**.
3. Add:
   ```
   http://localhost/callback
   ```
   Entra ignores the port for `localhost` URIs, so RunDrive can use an ephemeral loopback port. The path must match exactly: a bare `http://localhost` will **not** match `/callback`.
4. Do **not** add a Web redirect URI. That would make Entra treat the app as a confidential client and require a secret.
5. `Allow public client flows` is not required for the loopback authorization-code + PKCE flow. Enable it only if you later add device-code fallback.

## 4. Add delegated permissions

1. Open **API permissions** → **Add a permission** → **Microsoft Graph** → **Delegated permissions**.
2. Add:
   - `Files.ReadWrite`
   - `offline_access`
   - `User.Read`
3. You do not need `Files.ReadWrite.All`, `Sites.*`, or admin consent for the personal MVP.
4. Do not add application permissions.

`Files.ReadWrite` is enough for the signed-in user's own OneDrive, and for personal accounts it also covers files shared with that user. It is the least-privilege choice for this app.

## 5. Do not create a client secret

RunDrive is a native/public client:

- no **Certificates & secrets** entry;
- no secret in the binary, config, or environment;
- PKCE protects the authorization-code exchange.

If a tutorial tells you to create a client secret for a desktop app, it is wrong for this architecture.

## 6. Configure RunDrive

The client id and tenant are compiled into the binary from `config/app.toml`.
There is no runtime environment or user-config override: a packaged build uses
this registration and nothing else. The required keys are:

```toml
client_id = "<application-client-id>"
tenant = "consumers"
```

## 7. Runtime endpoints

RunDrive uses:

```text
authority: https://login.microsoftonline.com/consumers
authorize: https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize
token:     https://login.microsoftonline.com/consumers/oauth2/v2.0/token
Graph:     https://graph.microsoft.com/v1.0
scopes:    Files.ReadWrite offline_access User.Read
redirect:  http://localhost:<ephemeral-port>/callback
```

Microsoft Graph v1.0 only. Do not use beta endpoints.

## 8. Troubleshooting

| Symptom | Likely cause |
|---|---|
| `AADSTS16000` | Personal account has no manageable Entra tenant; create/use a tenant |
| `AADSTS50011` / redirect mismatch | Redirect URI is not registered as `http://localhost/callback` under Mobile and desktop applications; the path must match |
| `AADSTS65001` / consent required | User consent was not completed, or the tenant blocks the app |
| `invalid_client` | You are using a Web platform/client secret instead of a public client |
| 403 from Graph | Missing scope, tenant policy, or admin consent required |
| 401 after an hour | Access token expired; refresh token flow failed or was revoked |

Never paste tokens or authorization codes into issues or logs.
