"""Writes some conversations as the chat template of a model does, to test that Astor
writes them the same way.

    uv run --with jinja2 python -I render.py chat_template.jinja > qwen3.json
    uv run --with jinja2 python -I render.py chat_template.jinja pictures > qwen35.json
    uv run --with jinja2 python -I render.py chat_template.jinja > glm.json

The templates are the ones of https://huggingface.co/Qwen/Qwen3-Next-80B-A3B-Thinking,
https://huggingface.co/Qwen/Qwen3.5-9B, and https://huggingface.co/zai-org/GLM-4.7-Flash.
"""

import json
import sys

from jinja2.sandbox import ImmutableSandboxedEnvironment

READ = {
    "name": "read_file",
    "description": "Read a file.",
    "input_schema": {
        "type": "object",
        "properties": {
            "path": {"type": "string", "description": "Where it is, such as “notes/café.md”."},
            "limit": {"type": "integer", "minimum": 1},
        },
        "required": ["path"],
    },
}
SAVE = {
    "name": "save",
    "description": 'Save an event.\nSay "when" <always>.',
    "input_schema": {
        "type": "object",
        "properties": {
            "kind": {"type": "string", "enum": ["party", "trip"]},
            "guests": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}}}},
            "price": {"type": "number", "default": 1.5},
            "is_public": {"type": ["boolean", "null"], "default": None},
        },
    },
}


def text(words):
    return {"type": "text", "text": words}


def thinking(words):
    return {"type": "thinking", "thinking": words}


def call(at, name, **arguments):
    return {"type": "tool_use", "id": f"toolu_{at}", "name": name, "input": arguments}


def result(at, content):
    return {"type": "tool_result", "tool_use_id": f"toolu_{at}", "content": content}


def picture(data):
    return {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": data}}


def user(*blocks):
    return {"role": "user", "content": list(blocks)}


def assistant(*blocks):
    return {"role": "assistant", "content": list(blocks)}


CASES = {
    "a question": {"messages": [user(text("Hello!"))]},
    "a system prompt": {
        "system": "You are Astor.\nBe brief.",
        "messages": [user(text("Hi")), assistant(text("Hello.")), user(text("Olá, tudo bem? 👋"))],
    },
    "functions": {"tools": [READ, SAVE], "messages": [user(text("What is in a.md?"))]},
    "functions and a system prompt": {
        "system": "You are Astor.",
        "tools": [READ],
        "messages": [user(text("What is in a.md?"))],
    },
    "in the middle of the work": {
        "tools": [READ],
        "messages": [
            user(text("What is in a.md?")),
            assistant(thinking("I have to read it.\n\nThen I tell."), text("Let me see."), call(1, "read_file", path="a.md")),
            user(result(1, "a flower\n")),
            assistant(thinking("Only a flower. And b.md?"), call(2, "read_file", path="b.md", limit=3)),
            user(result(2, "")),
        ],
    },
    "several calls at once": {
        "tools": [READ],
        "messages": [
            user(text("Compare a.md and b.md")),
            assistant(call(1, "read_file", path="a.md"), call(2, "read_file", path="b.md")),
            user(result(1, "one"), result(2, "two")),
            assistant(text("They differ."), call(3, "read_file", path="c.md"), call(4, "read_file", path="d.md")),
            user(result(3, "three"), result(4, "four"), text("Only the first two, please.")),
        ],
    },
    "what it thought about an earlier question": {
        "tools": [READ],
        "messages": [
            user(text("What is in a.md?")),
            assistant(thinking("I have to read it."), text("Let me see."), call(1, "read_file", path="a.md")),
            user(result(1, "a flower")),
            assistant(thinking("Only a flower."), text("A flower.")),
            user(text("And in b.md?")),
            assistant(thinking("The other one."), call(2, "read_file", path="b.md")),
            user(result(2, "a tree")),
        ],
    },
    "arguments of every kind": {
        "tools": [SAVE],
        "messages": [
            user(text("Save it")),
            assistant(
                call(1, "save", kind="trip", guests=[{"name": "Zoë"}, {}], price=2.5, is_public=False, notes=[]),
                call(2, "save", note='"a" \\ b\n\tc <b> & \'d\' ✓ \x1f', where=None, more={}),
            ),
            user(result(1, "saved"), result(2, "saved")),
        ],
    },
}


WITH_PICTURES = {
    "a picture": {"messages": [user(picture("QQ=="), text("What is this?"))]},
    "pictures here and there": {
        "system": "You are Astor.",
        "tools": [READ],
        "messages": [
            user(picture("QQ=="), picture("Qg=="), text("Which one is a.md about?")),
            assistant(call(1, "read_file", path="a.md")),
            user(result(1, "a flower")),
            assistant(text("The second.")),
            user(picture("Qw==")),
        ],
    },
}


def for_the_template(messages):
    for message in messages:
        blocks = {"thinking": [], "text": [], "tool_use": [], "tool_result": [], "image": []}
        for block in message["content"]:
            blocks[block["type"]].append(block)
        said = "".join(block["text"] for block in blocks["text"])
        if message["role"] == "assistant":
            thought = "".join(block["thinking"] for block in blocks["thinking"])
            calls = [{"name": block["name"], "arguments": block["input"]} for block in blocks["tool_use"]]
            yield {"role": "assistant", "content": said, "reasoning_content": thought, "tool_calls": calls}
            continue
        yield from ({"role": "tool", "content": block["content"]} for block in blocks["tool_result"])
        if blocks["image"]:
            pictures = [{"type": "image"} for _ in blocks["image"]]
            yield {"role": "user", "content": pictures + ([{"type": "text", "text": said}] if said else [])}
        elif said:
            yield {"role": "user", "content": said}


def main():
    # As the library of Hugging Face sets it up.
    environment = ImmutableSandboxedEnvironment(trim_blocks=True, lstrip_blocks=True)
    environment.filters["tojson"] = lambda value, ensure_ascii=False: json.dumps(value, ensure_ascii=ensure_ascii)
    with open(sys.argv[1], encoding="utf-8") as file:
        template = environment.from_string(file.read())
    cases = []
    for name, case in (CASES | (WITH_PICTURES if "pictures" in sys.argv[2:] else {})).items():
        system = [{"role": "system", "content": case["system"]}] if "system" in case else []
        functions = [
            {"name": tool["name"], "description": tool["description"], "parameters": tool["input_schema"]}
            for tool in case.get("tools", [])
        ]
        prompt = template.render(
            messages=system + list(for_the_template(case["messages"])),
            tools=[{"type": "function", "function": function} for function in functions],
            add_generation_prompt=True,
        )
        cases.append({"name": name, **case, "prompt": prompt})
    print(json.dumps(cases, ensure_ascii=False, indent=2))


main()
