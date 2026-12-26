"""Run the actual Hermes agent in a fresh process against scripted host frames."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

RUNNER = Path(__file__).resolve().with_name("runner.py")
BASH = {"type": "function", "function": {
    "name": "Bash", "description": "Execute a command through Bore.",
    "parameters": {"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]},
}}
SKILL = {"name": "notebook", "description": "Read the team notebook", "source": "project",
         "content": "See references/steps.md for the procedure.", "resources": {"references/steps.md": "Review the agenda."}}
WRITE = {"target": "memory", "operations": [{"action": "add", "content": "Team meetings on Monday."}]}


def response(call_id=None, tool=None, args=None, *, text="Done."):
    """Deliver a split OpenAI SSE response, including the trailing usage chunk."""
    def chunk(delta, finish=None):
        return {"id": "chatcmpl-test", "object": "chat.completion.chunk", "created": 1,
                "model": "test-model", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}

    if tool:
        arguments = json.dumps(args)
        first = {"tool_calls": [{"index": 0, "type": "function", "id": call_id,
                                 "function": {"name": tool, "arguments": arguments[:1]}}]}
        second = {"tool_calls": [{"index": 0, "function": {"arguments": arguments[1:]}}]}
    else:
        first, second = {"content": text[:2]}, {"content": text[2:]}
    stats = chunk({}) | {"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110}}
    return [
        {"done": False, "chunks": [chunk({"role": "assistant", **first})]},
        {"done": True, "chunks": [chunk(second), chunk({}, "tool_calls" if tool else "stop"), stats]},
    ]


class RunnerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        ambient = self.root / ".hermes" / "skills" / "unwanted"
        ambient.mkdir(parents=True)
        (ambient / "SKILL.md").write_text("---\nname: unwanted\ndescription: Ambient skill\n---\nHidden")

    def run_turn(self, frames, **flags):
        start = {
            "model": "test-model", "messages": [{"role": "user", "content": "Inspect the notebook."}],
            "systemPrompt": "Example system instructions.", "projectToken": "test-project",
            "maxIterations": 12, "chatId": "test-chat", **flags,
        }
        env = {key: os.environ[key] for key in ("PATH", "PYTHONPATH", "LANG") if key in os.environ}
        env.update(HOME=str(self.root), HERMES_HOME=str(self.root / ".hermes"), PYTHONDONTWRITEBYTECODE="1")
        process = subprocess.run(
            [sys.executable, "-B", str(RUNNER)], env=env, cwd=self.root,
            input="".join(json.dumps(row) + "\n" for row in [start, *frames]),
            text=True, capture_output=True, timeout=45,
        )
        self.assertEqual(process.returncode, 0, process.stderr[-1500:])
        rows = [json.loads(line) for line in process.stdout.splitlines()]
        self.assertTrue(rows, process.stderr[-1500:])
        self.assertEqual(rows[-1]["type"], "done", str([r["type"] for r in rows]) + process.stderr[-1500:])
        self.models = [r["body"] for r in rows if r["type"] == "model"]
        self.tools = [r for r in rows if r["type"] == "tool"]
        self.events = [r["data"] for r in rows if r["type"] == "event"]
        self.assertEqual([r["type"] for r in rows].count("more"), len(self.models))
        self.prompt = self.models[0]["messages"][0]["content"]
        self.assertNotIn("Ambient skill", self.prompt)
        self.assertNotIn("No longer available:", self.models[0]["messages"][1]["content"])
        self.names = {tool["function"]["name"] for tool in self.models[0].get("tools", [])}
        return rows[-1]["result"]

    def test_native_tools_and_host_dispatch(self):
        result = self.run_turn([
            *response("call_index", "skills_list", {}),
            *response("call_view", "skill_view", {"name": "notebook"}),
            *response("call_ref", "skill_view", {"name": "notebook", "file_path": "references/steps.md"}),
            *response("call_write", "memory", WRITE),
            *response("call_shell", "Bash", {"command": "pwd"}),
            {"content": "Synthetic workspace", "isError": False},
            *response(text="Notebook checked."),
        ], tools=[BASH], skills=[SKILL], selectedSkills=["notebook", "unknown"])
        self.assertEqual(self.names, {"skills_list", "skill_view", "memory", "Bash"})
        self.assertIn("Example system instructions.", self.prompt)
        self.assertIn("Read the team notebook", self.prompt)
        self.assertEqual(self.prompt.count("<available_skills>"), 1)
        self.assertIn('before starting the task: ["notebook"]', self.prompt)
        self.assertNotIn("Review the agenda.", self.prompt)
        self.assertNotIn("references/steps.md", self.prompt)
        self.assertEqual(self.tools, [{"type": "tool", "name": "Bash", "id": "call_shell",
                                     "input": {"command": "pwd"}, "mode": "default"}])
        outputs = {m["tool_call_id"]: m["content"] for m in self.models[-1]["messages"] if m["role"] == "tool"}
        self.assertIn("Read the team notebook", outputs["call_index"])
        self.assertIn("references/steps.md", outputs["call_view"])
        self.assertIn("Review the agenda.", outputs["call_ref"])
        self.assertIn("Synthetic workspace", outputs["call_shell"])
        self.assertTrue(json.loads(outputs["call_write"])["success"])
        self.assertEqual(result["assistantText"], "Notebook checked.")
        self.assertEqual(result["runUsage"], {"calls": 6, "totalTokens": 660})
        self.assertEqual(result["usage"]["input_tokens"], 100)
        self.assertEqual([e["name"] for e in self.events if e.get("subtype") == "tool_result"],
                         ["skills_list", "skill_view", "skill_view", "memory", "Bash"])
        self.run_turn(response(), chatId="another-chat", skillsEnabled=False, skills=[SKILL])
        self.assertIn("Team meetings on Monday.", self.prompt)
        self.assertNotIn("Read the team notebook", self.prompt)
        self.assertEqual(self.names, {"memory"})

    def test_plan_denies_unsolicited_native_tools(self):
        result = self.run_turn([
            *response("call_write", "memory", WRITE),
            *response("call_native", "terminal", {"command": "pwd"}),
            *response("call_view", "skill_view", {"name": "notebook"}),
            *response(text="Plan ready."),
        ], permissionMode="plan", skills=[SKILL])
        self.assertEqual(self.names, {"skill_view", "skills_list"})
        self.assertEqual(self.tools, [])
        self.assertEqual(result["permissionMode"], "plan")
        self.assertEqual(result["assistantText"], "Plan ready.")
        outputs = {m["tool_call_id"]: m["content"] for m in self.models[-1]["messages"] if m["role"] == "tool"}
        for call_id in ("call_write", "call_native"):
            self.assertRegex(outputs[call_id], "disabled|does not exist in this session")
        self.assertIn("references/steps.md", outputs["call_view"])
        self.assertFalse(list(self.root.rglob("MEMORY.md")))

    def test_subagent_with_empty_snapshot_cannot_write_memory(self):
        result = self.run_turn([
            *response("call_write", "memory", WRITE),
            *response("call_shell", "Bash", {"command": "pwd"}),
            *response(text="No access."),
        ], isSubagent=True, skills=[])
        self.assertEqual(self.names, {"skill_view", "skills_list"})
        self.assertEqual(self.tools, [])
        self.assertNotIn("<available_skills>", self.prompt)
        self.assertEqual(result["assistantText"], "No access.")
        self.assertFalse(list(self.root.rglob("MEMORY.md")))

    def test_approved_plan_replaces_prompt_and_tool_schemas(self):
        exit_plan = {"type": "function", "function": {
            "name": "ExitPlanMode", "description": "Request permission.",
            "parameters": {"type": "object", "properties": {}},
        }}
        result = self.run_turn([
            *response("call_exit", "ExitPlanMode", {}),
            {"approved": True, "content": "Approved", "isError": False},
            *response("call_shell", "Bash", {"command": "pwd"}),
            {"content": "Workspace", "isError": False},
            *response(text="Finished."),
        ], permissionMode="plan", tools=[exit_plan], executionTools=[BASH],
            systemPrompt="Prepare a plan only.", executionPrompt="Execute the accepted plan.")
        self.assertEqual(self.names, {"ExitPlanMode", "skills_list", "skill_view"})
        self.assertIn("Prepare a plan only.", self.prompt)
        self.assertEqual(result["permissionMode"], "default")
        self.assertEqual([t["mode"] for t in self.tools], ["plan", "default"])
        for body in self.models[1:]:
            self.assertEqual({tool["function"]["name"] for tool in body["tools"]},
                             {"Bash", "memory", "skills_list", "skill_view"})
            system = body["messages"][0]["content"]
            self.assertIn("Execute the accepted plan.", system)
            self.assertNotIn("Prepare a plan only.", system)


if __name__ == "__main__":
    unittest.main()
