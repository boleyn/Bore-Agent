import { defineHostTool } from "../types";

export const ReadTool = defineHostTool({
  name: "Read",
  toolset: "file",
  readOnly: true,
  description:
    "Read a file from the workspace. Use a project-relative path such as src/App.tsx or a full path within the cloud project. " +
    "Returns content with line numbers (cat -n format). Use offset/limit for large files, or char_offset/char_limit for long single-line logs (zero-based character offset).",
  parameters: {
    type: "object",
    properties: {
      file_path: { type: "string", description: "Path of the file in the current project" },
      char_offset: { type: "integer", minimum: 0 },
      char_limit: { type: "integer", minimum: 1, maximum: 12000 },
      offset: { type: "number", description: "1-based line number to start reading from" },
      limit: { type: "number", description: "Max number of lines to read (default 2000)" },
    },
    required: ["file_path"],
  },
});

export const WriteTool = defineHostTool({
  name: "Write",
  toolset: "file",
  description: "Create or overwrite a file in the workspace with the given content. Parent directories are created automatically.",
  parameters: {
    type: "object",
    properties: {
      file_path: { type: "string", description: "Path of the file in the current project" },
      content: { type: "string", description: "Full file content" },
    },
    required: ["file_path", "content"],
  },
});

export const EditTool = defineHostTool({
  name: "Edit",
  toolset: "file",
  description:
    "Replace an exact string in a file. old_string must match exactly (including whitespace) and be unique unless replace_all is true. " +
    "Use an empty old_string to create a new file.",
  parameters: {
    type: "object",
    properties: {
      file_path: { type: "string" },
      old_string: { type: "string", description: "Exact text to replace" },
      new_string: { type: "string", description: "Replacement text" },
      replace_all: { type: "boolean", description: "Replace every occurrence" },
    },
    required: ["file_path", "old_string", "new_string"],
  },
});

export const GlobTool = defineHostTool({
  name: "Glob",
  toolset: "file",
  readOnly: true,
  description: 'Find files by glob pattern (e.g. "**/*.tsx", "src/**/index.ts"). Returns matching file paths.',
  parameters: {
    type: "object",
    properties: {
      pattern: { type: "string" },
      path: { type: "string", description: "Directory to search in (defaults to the project directory)" },
    },
    required: ["pattern"],
  },
});

export const GrepTool = defineHostTool({
  name: "Grep",
  toolset: "file",
  readOnly: true,
  description:
    "Search file contents with a Rust regular expression. output_mode: files_with_matches (default), content (matching lines with line numbers), count.",
  parameters: {
    type: "object",
    properties: {
      pattern: { type: "string" },
      path: { type: "string", description: "Directory or file to search (defaults to the project directory)" },
      glob: { type: "string", description: 'Filter files by glob, e.g. "*.ts"' },
      output_mode: { type: "string", enum: ["content", "files_with_matches", "count"] },
      case_insensitive: { type: "boolean" },
    },
    required: ["pattern"],
  },
});
