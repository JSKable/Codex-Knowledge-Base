"""Drive Codex's MCP connector the way Claude does, with the official MCP Python SDK:
discovery -> dynamic client registration -> sign-in + consent -> tokens (PKCE) -> tools -> refresh.

    python -m venv .venv && .venv/bin/pip install -r tests/mcp/requirements.txt
    .venv/bin/python tests/mcp/sdk_flow.py http://localhost:8099   (needs the demo content and ada@example.com)
"""
import asyncio, sys, re, json
from urllib.parse import urlparse, parse_qs
import httpx2
from mcp import Client
from mcp.client.streamable_http import streamable_http_client
from mcp.client.auth import OAuthClientProvider
from mcp.shared.auth import OAuthClientMetadata, AuthorizationCodeResult, OAuthToken, OAuthClientInformationFull

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://localhost:8099"
EMAIL, PASSWORD = "ada@example.com", "supersecret1"
REDIRECT = "http://localhost:3999/callback"
ok_count = fail = 0
def check(name, cond, extra=""):
    global ok_count, fail
    ok_count += bool(cond); fail += (not cond)
    print(("ok   " if cond else "FAIL ") + name + (f"  [{extra}]" if extra and not cond else ""))

class Mem:
    def __init__(self): self.tokens = None; self.client = None
    async def get_tokens(self): return self.tokens
    async def set_tokens(self, t): self.tokens = t
    async def get_client_info(self): return self.client
    async def set_client_info(self, c): self.client = c

result = {}
async def redirect_handler(url: str):
    # what the person does in their browser: open the consent page, sign in, allow
    async with httpx2.AsyncClient() as h:
        page = await h.get(url)
        check("consent page opens", page.status_code == 200 and "wants to use" in page.text, page.status_code)
        check("consent page can't be framed", page.headers.get("x-frame-options") == "DENY")
        form = dict(re.findall(r'<input type="hidden" name="([a-z_]+)" value="([^"]*)">', page.text))
        form = {k: v.replace("&amp;", "&").replace("&quot;", '"').replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">") for k, v in form.items()}
        bad = await h.post(f"{BASE}/oauth/authorize", data={**form, "email": EMAIL, "password": "wrong", "decision": "allow"})
        check("wrong password stays on the page", bad.status_code == 200 and "didn" in bad.text)
        r = await h.post(f"{BASE}/oauth/authorize", data={**form, "email": EMAIL, "password": PASSWORD, "decision": "allow"})
        check("allow redirects back with a code", r.status_code in (302, 303) and "code=" in r.headers.get("location", ""), r.status_code)
        q = parse_qs(urlparse(r.headers["location"]).query)
        result["code"], result["state"], result["iss"] = q["code"][0], q.get("state", [None])[0], q.get("iss", [None])[0]

async def callback_handler():
    return AuthorizationCodeResult(code=result["code"], state=result["state"], iss=result["iss"])

async def main():
    storage = Mem()
    provider = OAuthClientProvider(
        server_url=f"{BASE}/mcp",
        client_metadata=OAuthClientMetadata(client_name="SDK test client", redirect_uris=[REDIRECT], grant_types=["authorization_code", "refresh_token"], response_types=["code"], token_endpoint_auth_method="none"),
        storage=storage, redirect_handler=redirect_handler, callback_handler=callback_handler,
    )
    async with Client(streamable_http_client(f"{BASE}/mcp", http_client=httpx2.AsyncClient(auth=provider, timeout=30))) as c:
        check("registered via DCR", storage.client is not None and storage.client.client_id.startswith("cdx_"))
        check("got access + refresh tokens", storage.tokens is not None and storage.tokens.refresh_token)
        tools = (await c.list_tools()).tools
        names = [t.name for t in tools]
        check(f"tools listed ({len(names)})", {"search", "get_page", "list_spaces", "list_pages", "create_page", "append_to_page", "add_comment", "add_database_row"} <= set(names), names)
        r = await c.call_tool("search", {"query": "deploy"})
        text = r.content[0].text
        check("search finds the handbook", "Engineering handbook" in text and not r.is_error, text[:200])
        pid = re.search(r"id: ([0-9a-f]{16})", text).group(1)
        r = await c.call_tool("get_page", {"page_id": pid}); text = r.content[0].text
        check("get_page returns Markdown", text.count("#") > 2 and "URL:" in text, text[:200])
        r = await c.call_tool("list_spaces", {}); text = r.content[0].text
        check("list_spaces", "Engineering" in text)
        space = re.search(r"Engineering — id: ([0-9a-f]{16})", text).group(1)
        r = await c.call_tool("list_pages", {"space_id": space}); check("list_pages outline", "Engineering handbook" in r.content[0].text)
        r = await c.call_tool("create_page", {"space_id": space, "title": "Made by Claude", "content": "# Plan\n- one\n- [ ] two\n```\ncode\n```"})
        text = r.content[0].text; check("create_page", "Created" in text and not r.is_error, text)
        new = re.search(r"id: ([0-9a-f]{16})", text).group(1)
        r = await c.call_tool("append_to_page", {"page_id": new, "content": "Added later"}); check("append_to_page", "Added 1 block" in r.content[0].text, r.content[0].text)
        r = await c.call_tool("get_page", {"page_id": new}); text = r.content[0].text
        check("the new page reads back", "## Plan" in text and "- [ ] two" in text and "Added later" in text and "```\ncode\n```" in text, text)
        r = await c.call_tool("add_comment", {"page_id": new, "text": "Looks good"}); check("add_comment", "Comment added" in r.content[0].text, r.content[0].text)
        r = await c.call_tool("get_comments", {"page_id": new}); check("get_comments", "Looks good" in r.content[0].text)
        r = await c.call_tool("search", {"query": "platform tasks", "kind": "database"}); text = r.content[0].text
        dbid = re.search(r"id: ([0-9a-f]{16})", text).group(1)
        r = await c.call_tool("get_page", {"page_id": dbid}); check("database reads as a table", "| " in r.content[0].text and "rows" in r.content[0].text, r.content[0].text[:300])
        r = await c.call_tool("add_database_row", {"database_id": dbid, "values": {"Task": "Row from Claude", "Nope": "x"}})
        text = r.content[0].text; check("add_database_row (and says what it couldn't set)", "Row added" in text and "Nope" in text, text)
        r = await c.call_tool("get_page", {"page_id": "doesnotexist0000"}); check("errors come back as tool errors", r.is_error)
        r = await c.call_tool("ask", {"question": "How do we deploy?"}); check("ask answers with sources", "Sources:" in r.content[0].text, r.content[0].text[:200])
        first_access = storage.tokens.access_token
    # refresh
    async with httpx2.AsyncClient() as h:
        r = await h.post(f"{BASE}/oauth/token", data={"grant_type": "refresh_token", "refresh_token": storage.tokens.refresh_token, "client_id": storage.client.client_id})
        check("refresh issues new tokens", r.status_code == 200 and r.json()["access_token"] != first_access, r.text)
        again = await h.post(f"{BASE}/oauth/token", data={"grant_type": "refresh_token", "refresh_token": storage.tokens.refresh_token, "client_id": storage.client.client_id})
        check("an old refresh token can't be reused", again.status_code == 400)
        old = await h.post(f"{BASE}/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"}, headers={"Authorization": f"Bearer {first_access}", "Accept": "application/json, text/event-stream"})
        check("the old access token stops working", old.status_code == 401 and "invalid_token" in old.headers.get("www-authenticate", ""), old.status_code)
        new_access = r.json()["access_token"]
        ok_ = await h.post(f"{BASE}/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"}, headers={"Authorization": f"Bearer {new_access}", "Accept": "application/json, text/event-stream"})
        check("the new access token works", ok_.status_code == 200 and "tools" in ok_.json()["result"])
        # the token only works at /mcp, not the REST API
        rest = await h.get(f"{BASE}/api/spaces", headers={"Authorization": f"Bearer {new_access}"})
        check("connector tokens don't open the REST API", rest.status_code == 401, rest.status_code)
    print(f"\n{ok_count} passed, {fail} failed")
    sys.exit(1 if fail else 0)

asyncio.run(main())
