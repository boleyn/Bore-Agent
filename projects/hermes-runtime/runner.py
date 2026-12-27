"""One official Hermes AIAgent turn on an authenticated Bore cloud computer.

Hermes owns inference, iteration and tool execution. Its OpenAI client writes to
the existing authenticated model channel. No API credential enters the VM.
"""
from __future__ import annotations

import hashlib
import json
import os
import sys
import threading
import uuid
from pathlib import Path

# stdout is a framed protocol, even during import and during SDK shutdown.
if __name__ == "__main__":
    wire = os.fdopen(os.dup(1), "w", encoding="utf-8", buffering=1)
    os.dup2(2, 1)
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import httpx
import openai
from run_agent import AIAgent
from agent.inline_tool_executors import INLINE_TOOL_EXECUTORS
from knowledge import Knowledge


class Channel:
    """Keep replies paired with requests even when Hermes uses tool threads."""
    def __init__(self, output, source):
        self.output, self.source = output, source
        self.lock = threading.Lock()

    def send(self, frame):
        with self.lock:
            self.output.write(json.dumps(frame, ensure_ascii=False, separators=(",", ":")) + "\n")
            self.output.flush()
            if frame["type"] not in ("model", "more", "tool"):
                return
            line = self.source.readline()
            if not line:
                raise EOFError("gateway closed")
            return json.loads(line)


class ModelStream(httpx.SyncByteStream):
    """Reconstitute the provider SSE stream from bounded host-protocol frames."""
    def __init__(self, turn, body):
        self.turn, self.body = turn, body

    def __iter__(self):
        frame = {"type": "model", "body": self.body}
        while True:
            batch = self.turn.channel.send(frame)
            if "error" in batch:
                raise RuntimeError("provider unavailable")
            for chunk in batch["chunks"]:
                yield ("data: " + json.dumps(chunk, ensure_ascii=False) + "\n\n").encode()
            if batch["done"]:
                yield b"data: [DONE]\n\n"
                return
            frame = {"type": "more"}


class ModelTransport(httpx.BaseTransport):
    def __init__(self, turn):
        self.turn = turn

    def handle_request(self, request):
        if request.method != "POST" or request.url.path != "/v1/chat/completions":
            raise RuntimeError("unexpected model endpoint")
        body = json.loads(request.read())
        # Hermes freezes the active prompt at conversation start. An approved
        # ExitPlanMode changes both the tool set and instructions mid-turn.
        if self.turn.approved_prompt:
            first = body["messages"][0]
            if first["role"] != "system":
                raise RuntimeError("missing execution prompt")
            first["content"] = self.turn.approved_prompt
        if not body.get("stream"):
            raise RuntimeError("expected streaming request")
        return httpx.Response(200, headers={"content-type": "text/event-stream"},
                              stream=ModelStream(self.turn, body))


class CloudAgent(AIAgent):
    """Bind the official SDK to the local host, including its retry clients."""
    def _create_request_openai_client(self, *, reason, api_kwargs=None):
        return openai.OpenAI(
            base_url=self.base_url, api_key="bore-channel", max_retries=0,
            http_client=httpx.Client(transport=ModelTransport(self.turn), trust_env=False),
        )

    def _execute_tool_calls(self, assistant_message, messages, effective_task_id, api_call_count=0):
        # An unsolicited native tool must never fall through to a different
        # executor (particularly in read-only plan mode).
        calls = assistant_message.tool_calls
        if any(call.function.name not in self.valid_tool_names for call in calls):
            for call in calls:
                messages.append({"role": "tool", "tool_call_id": call.id,
                                 "content": "Tool batch disabled in this mode."})
            return
        super()._execute_tool_calls(assistant_message, messages, effective_task_id, api_call_count)


class Turn:
    """Translate Hermes callbacks. The Rust host owns the turn state and UI protocol."""
    def __init__(self, start, knowledge, channel):
        self.start, self.knowledge, self.channel = start, knowledge, channel
        self.mode = start.get("permissionMode", "default")
        self.approved_prompt = None

    def dispatch(self, name, args, call_id):
        if name in {"skills_list", "skill_view", "memory"}:
            return self.knowledge.call(name, args, self.mode)
        answer = self.channel.send({"type": "tool", "id": call_id, "name": name,
                                    "input": args, "mode": self.mode})
        # Only the host can release the execution prompt and expanded schemas.
        if execute := answer.get("execute"):
            self.mode = self.start["permissionMode"] = "default"
            self.bind(execute["tools"])
            self.approved_prompt = self.agent._build_system_prompt(self.prompt(execute["prompt"]))
        return answer["content"]

    def bind(self, tools):
        # Hermes' inline dispatch table supplies the actual tool call ID. Each
        # process owns a single turn, so callbacks never cross users or runs.
        schemas = list(tools) + self.knowledge.schemas(self.mode)
        self.agent.tools = schemas
        self.agent.valid_tool_names = {tool["function"]["name"] for tool in schemas}
        for name in self.agent.valid_tool_names:
            INLINE_TOOL_EXECUTORS[name] = (
                lambda agent, args, ctx, tool=name: self.dispatch(tool, args, ctx.tool_call_id)
            )

    def prompt(self, base):
        return "\n\n".join(filter(None, [base, self.knowledge.prompt(include_index=False)]))

    def run(self):
        start = self.start
        messages = start["messages"]
        if not messages or messages[-1].get("role") != "user":
            raise ValueError("expected a user message")
        identity = [start.get("projectToken"), start.get("chatId") or str(uuid.uuid4())]
        if start.get("isSubagent"):
            identity.append(str(uuid.uuid4()))
        session = "bore-" + hashlib.sha256(json.dumps(identity).encode()).hexdigest()[:32]
        # The URL is a non-listening sentinel. The HTTP transport above supplies
        # the actual authenticated model stream, including per-user model choices.
        self.agent = CloudAgent(
            base_url="http://127.0.0.1:1/v1", api_key="bore-channel", provider="custom",
            api_mode="chat_completions", model=start["model"], session_id=session,
            enabled_toolsets=[], max_iterations=start.get("maxIterations", 32),
            quiet_mode=True, skip_context_files=True, skip_memory=True,
            skip_background_review=True, save_trajectories=False, platform="api_server",
            cwd=os.getcwd(),
            stream_delta_callback=lambda text: self.channel.send({"type": "text", "text": text}),
            reasoning_callback=lambda text: self.channel.send({"type": "reasoning", "text": text}),
            tool_start_callback=lambda call_id, name, args: self.channel.send(
                {"type": "tool_start", "id": call_id, "name": name, "input": args}),
            tool_complete_callback=lambda call_id, name, args, content: self.channel.send(
                {"type": "tool_end", "id": call_id, "name": name, "input": args, "content": content}),
        )
        self.agent.turn = self
        self.bind(start.get("tools") or [])
        try:
            result = self.agent.run_conversation(
                user_message=messages[-1]["content"], conversation_history=messages[:-1],
                system_message=self.prompt(start.get("systemPrompt", "")),
            )
        finally:
            self.agent.close()
        if result.get("failed") or result.get("interrupted"):
            raise RuntimeError("Hermes did not finish the turn")
        return {key: result.get(key) for key in (
            "final_response", "messages", "completed", "input_tokens", "output_tokens"
        )}


def main():
    channel = Channel(wire, sys.stdin)
    try:
        start = json.loads(sys.stdin.readline())
        with Knowledge(start) as knowledge:
            result = Turn(start, knowledge, channel).run()
        channel.send({"type": "done", "result": result})
    except Exception as error:
        print("Hermes turn failed:", type(error).__name__, file=sys.stderr)
        channel.send({"type": "error", "error": "hermes_agent_failed"})


if __name__ == "__main__":
    main()
