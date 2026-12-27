"""A scripted stdio MCP server for the skills extension and the server prerequisite tests.

Usage: skills_mcp_server.py MODE [METHOD_LOG]

MODE: none, listed, many, cursor_loop, error, timeout, malformed, hostile. Every request method is
appended to METHOD_LOG.
"""

import json
import sys

EXTENSION = "io.modelcontextprotocol/skills"
MODE = sys.argv[1]
LOG = sys.argv[2] if len(sys.argv) > 2 else None


def skill(name, description):
    return {
        "uri": "skill://%s/SKILL.md" % name,
        "frontmatter": {"name": name, "description": description},
        "resources": "dynamic",
    }


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def reply(request, result):
    send({"jsonrpc": "2.0", "id": request["id"], "result": result})


def fail(request, code, text):
    send({"jsonrpc": "2.0", "id": request["id"], "error": {"code": code, "message": text}})


def list_skills(request):
    cursor = (request.get("params") or {}).get("cursor")
    if MODE == "listed":
        if cursor is None:
            reply(request, {"skills": [skill("first", "The first skill")], "nextCursor": "2"})
        else:
            reply(request, {"skills": [skill("second", "The second skill")]})
    elif MODE == "many":
        reply(request, {"skills": [skill("s%03d" % i, "d") for i in range(150)]})
    elif MODE == "cursor_loop":
        reply(request, {"skills": [skill("loop", "d")], "nextCursor": "same"})
    elif MODE == "hostile":
        text = "esc\u001b[31m bidi\u202e zero\u200b " + "x" * 3000
        reply(request, {"skills": [skill("n" * 200, text)]})
    elif MODE == "malformed":
        reply(request, {"skills": "not a list"})
    elif MODE == "error":
        fail(request, -32603, "skills are broken")
    elif MODE != "timeout":
        fail(request, -32601, "method not found")


for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if LOG and method:
        with open(LOG, "a", encoding="utf-8") as file:
            file.write(method + "\n")
    if "id" not in message:
        continue
    if method == "initialize":
        capabilities = {"tools": {}}
        if MODE != "none":
            capabilities["extensions"] = {EXTENSION: {}}
        reply(
            message,
            {
                "protocolVersion": message["params"]["protocolVersion"],
                "capabilities": capabilities,
                "serverInfo": {"name": "scripted", "version": "1.0.0"},
            },
        )
    elif method == "tools/list":
        reply(
            message,
            {
                "tools": [
                    {
                        "name": "echo",
                        "description": "Echoes",
                        "inputSchema": {"type": "object"},
                    }
                ]
            },
        )
    elif method == "skills/list":
        list_skills(message)
    else:
        fail(message, -32601, "method not found")
