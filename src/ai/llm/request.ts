import Anthropic from '@anthropic-ai/sdk';
import { GoogleGenAI } from '@google/genai';
import type {
  ChatCompletion, ChatCompletionChunk, ChatCompletionCreateParamsNonStreaming,
  ChatCompletionCreateParamsStreaming, ChatCompletionMessageParam, ChatCompletionMessageToolCall,
  ChatCompletionTool,
} from 'openai/resources/chat/completions';
import { getNanoid } from '@/global/common/string/tools';

type CompletionFinishReason = ChatCompletionChunk.Choice['finish_reason'];
type NativeRequest = {
  protocol: 'anthropic' | 'google';
  baseURL: string;
  apiKey: string;
  body: ChatCompletionCreateParamsNonStreaming | ChatCompletionCreateParamsStreaming;
  signal?: AbortSignal;
  timeout?: number;
};

export function createNativeChatCompletion(request: NativeRequest) {
  switch (request.protocol) {
    case 'anthropic': return createAnthropicChatCompletion(request);
    case 'google': return createGoogleChatCompletion(request);
    default: throw new Error('不支持的模型协议');
  }
}

const sanitizeToolResultMessagesForProvider = (messages: ChatCompletionMessageParam[]) => {
  const toSafeToolArguments = (raw: unknown, toolCallId: string) => {
    const value = typeof raw === 'string' ? raw : String(raw ?? '');
    const trimmed = value.trim();
    if (!trimmed) return '{}';

    try {
      JSON.parse(trimmed);
      return trimmed;
    } catch {
      // Try to recover when concatenated fragments like `}{` appear.
      const objectStart = trimmed.indexOf('{');
      const objectEnd = trimmed.lastIndexOf('}');
      if (objectStart >= 0 && objectEnd > objectStart) {
        const candidate = trimmed.slice(objectStart, objectEnd + 1);
        try {
          JSON.parse(candidate);
          console.warn('[LLM Request][repair-tool-arguments-json]', {
            tool_call_id: toolCallId,
            strategy: 'extract-braced-json'
          });
          return candidate;
        } catch {
          // fall through
        }
      }
      console.warn('[LLM Request][invalid-tool-arguments-json-fallback]', {
        tool_call_id: toolCallId,
        argsLength: trimmed.length
      });
      return '{}';
    }
  };

  const sanitized: ChatCompletionMessageParam[] = [];
  let i = 0;
  while (i < messages.length) {
    const message = messages[i];

    if (message.role !== 'assistant') {
      if (message.role === 'tool') {
        console.warn('[LLM Request][drop-orphan-tool-result-before-provider]', {
          tool_call_id: (message as { tool_call_id?: string }).tool_call_id || '',
          reason: 'tool_message_without_immediately_preceding_assistant_tool_calls'
        });
      } else {
        sanitized.push(message);
      }
      i += 1;
      continue;
    }

    const calls = (message as { tool_calls?: ChatCompletionMessageToolCall[] }).tool_calls;
    if (!Array.isArray(calls) || calls.length === 0) {
      sanitized.push(message);
      i += 1;
      continue;
    }

    const repairedCalls = calls
      .filter((call): call is ChatCompletionMessageToolCall => Boolean(call && call.id))
      .map((call) => {
        if (call.type !== 'function' || !call.function) return call;
        return {
          ...call,
          function: {
            ...call.function,
            arguments: toSafeToolArguments(call.function.arguments, call.id || '')
          }
        } as ChatCompletionMessageToolCall;
      });
    const dedupedCalls: ChatCompletionMessageToolCall[] = [];
    const seenCallIds = new Set<string>();
    for (const call of repairedCalls) {
      const id = call.id || '';
      if (!id) continue;
      if (seenCallIds.has(id)) {
        console.warn('[LLM Request][drop-duplicated-assistant-tool-call-before-provider]', {
          tool_call_id: id,
          reason: 'duplicated_tool_call_id_in_single_assistant_message'
        });
        continue;
      }
      seenCallIds.add(id);
      dedupedCalls.push(call);
    }

    const pendingIds = new Set(dedupedCalls.map((call) => call.id).filter(Boolean));
    const matchedToolIds = new Set<string>();
    const matchedToolMessages: ChatCompletionMessageParam[] = [];

    let j = i + 1;
    while (j < messages.length && messages[j].role === 'tool') {
      const toolMessage = messages[j] as ChatCompletionMessageParam & { tool_call_id?: string };
      const toolCallId = toolMessage.tool_call_id || '';
      if (toolCallId && pendingIds.has(toolCallId) && !matchedToolIds.has(toolCallId)) {
        matchedToolIds.add(toolCallId);
        matchedToolMessages.push(messages[j]);
      } else {
        console.warn('[LLM Request][drop-invalid-tool-result-before-provider]', {
          tool_call_id: toolCallId,
          reason: toolCallId
            ? 'tool_call_id_not_found_or_duplicated_in_immediately_preceding_assistant_tool_calls'
            : 'missing_tool_call_id'
        });
      }
      j += 1;
    }

    const finalCalls = dedupedCalls.filter((call) => matchedToolIds.has(call.id || ''));
    if (finalCalls.length > 0) {
      sanitized.push({
        ...message,
        tool_calls: finalCalls
      } as ChatCompletionMessageParam);
      sanitized.push(...matchedToolMessages);
    } else {
      const hasAssistantText = (() => {
        const content = (message as { content?: unknown }).content;
        if (typeof content === 'string') return content.trim().length > 0;
        if (Array.isArray(content)) return content.length > 0;
        return false;
      })();
      if (hasAssistantText) {
        const { tool_calls: _ignore, ...rest } = message as ChatCompletionMessageParam & {
          tool_calls?: ChatCompletionMessageToolCall[];
        };
        sanitized.push(rest as ChatCompletionMessageParam);
      } else {
        console.warn('[LLM Request][drop-incomplete-assistant-tool-call-before-provider]', {
          tool_call_count: repairedCalls.length,
          reason: 'assistant_tool_calls_without_following_tool_results'
        });
      }
    }

    i = j;
  }

  return sanitized;
};

const toGoogleFinishReason = (reason: unknown): CompletionFinishReason => {
  const value = String(reason || '').trim().toUpperCase();
  switch (value) {
    case 'STOP':
      return 'stop';
    case 'MAX_TOKENS':
      return 'length';
    case 'SAFETY':
      return 'content_filter';
    default:
      return null;
  }
};

const toAnthropicFinishReason = (reason: unknown): CompletionFinishReason => {
  switch (reason) {
    case 'end_turn':
      return 'stop';
    case 'max_tokens':
      return 'length';
    case 'tool_use':
      return 'tool_calls';
    case 'stop_sequence':
      return 'stop';
    default:
      return null;
  }
};

const toAnthropicText = (content: unknown): string => {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content
    .map((item) => {
      if (!item || typeof item !== 'object') return '';
      const record = item as Record<string, unknown>;
      if (record.type === 'text') return typeof record.text === 'string' ? record.text : '';
      return '';
    })
    .filter(Boolean)
    .join('\n');
};

const parseToolInput = (raw: unknown) => {
  if (raw && typeof raw === 'object') return raw;
  const text = typeof raw === 'string' ? raw.trim() : '';
  if (!text) return {};
  try {
    const parsed = JSON.parse(text);
    if (parsed && typeof parsed === 'object') return parsed;
  } catch {}
  return {};
};

const toAnthropicMessages = (messages: ChatCompletionMessageParam[]) => {
  const systemParts: string[] = [];
  const output: Array<{ role: 'user' | 'assistant'; content: unknown[] }> = [];
  const pushMessage = (role: 'user' | 'assistant', blocks: unknown[]) => {
    if (blocks.length === 0) return;
    const last = output[output.length - 1];
    if (last && last.role === role) {
      last.content.push(...blocks);
      return;
    }
    output.push({ role, content: blocks });
  };

  messages.forEach((message) => {
    if (!message || typeof message !== 'object') return;
    if (message.role === 'system') {
      const text = toAnthropicText((message as { content?: unknown }).content);
      if (text.trim()) systemParts.push(text);
      return;
    }

    if (message.role === 'user') {
      const text = toAnthropicText((message as { content?: unknown }).content);
      pushMessage('user', text ? [{ type: 'text', text }] : []);
      return;
    }

    if (message.role === 'assistant') {
      const blocks: unknown[] = [];
      const text = toAnthropicText((message as { content?: unknown }).content);
      if (text) blocks.push({ type: 'text', text });

      const toolCalls = (message as { tool_calls?: ChatCompletionMessageToolCall[] }).tool_calls;
      if (Array.isArray(toolCalls)) {
        toolCalls.forEach((call) => {
          const id = typeof call?.id === 'string' && call.id ? call.id : getNanoid();
          const name =
            typeof call?.function?.name === 'string' && call.function.name
              ? call.function.name
              : 'tool';
          blocks.push({
            type: 'tool_use',
            id,
            name,
            input: parseToolInput(call?.function?.arguments),
          });
        });
      }
      pushMessage('assistant', blocks);
      return;
    }

    if (message.role === 'tool') {
      const toolCallId =
        typeof (message as { tool_call_id?: unknown }).tool_call_id === 'string'
          ? ((message as { tool_call_id?: string }).tool_call_id as string)
          : '';
      if (!toolCallId) return;
      pushMessage('user', [
        {
          type: 'tool_result',
          tool_use_id: toolCallId,
          content: toAnthropicText((message as { content?: unknown }).content),
        },
      ]);
    }
  });

  return {
    system: systemParts.join('\n\n').trim(),
    messages: output,
  };
};

const toAnthropicTools = (tools?: ChatCompletionTool[]) => {
  if (!Array.isArray(tools) || tools.length === 0) return undefined;
  const strictToolUseEnabled = process.env.ANTHROPIC_STRICT_TOOL_USE !== "0";
  const mapped = tools
    .filter((tool) => tool?.type === 'function' && tool.function)
    .map((tool) => ({
      name: tool.function.name,
      description: tool.function.description || '',
      ...(strictToolUseEnabled ? { strict: true } : {}),
      input_schema:
        tool.function.parameters && typeof tool.function.parameters === 'object'
          ? tool.function.parameters
          : { type: 'object', properties: {} },
    }));
  return mapped.length > 0 ? mapped : undefined;
};

const toAnthropicToolChoice = (toolChoice: unknown) => {
  if (toolChoice === 'required') return { type: 'any' };
  if (toolChoice === 'auto' || toolChoice == null) return { type: 'auto' };
  if (typeof toolChoice === 'object' && toolChoice) {
    const fnName = (toolChoice as { function?: { name?: unknown } }).function?.name;
    if (typeof fnName === 'string' && fnName.trim()) {
      return { type: 'tool', name: fnName.trim() };
    }
  }
  return { type: 'auto' };
};

const createAnthropicRequestBody = (
  body: ChatCompletionCreateParamsNonStreaming | ChatCompletionCreateParamsStreaming
) => {
  const safeMessages = Array.isArray(body.messages)
    ? sanitizeToolResultMessagesForProvider(body.messages)
    : [];
  const converted = toAnthropicMessages(safeMessages);
  const tools = toAnthropicTools(body.tools);
  const toolChoice = tools ? toAnthropicToolChoice((body as { tool_choice?: unknown }).tool_choice) : undefined;
  const maxTokens =
    typeof body.max_tokens === 'number' && Number.isFinite(body.max_tokens) && body.max_tokens > 0
      ? Math.floor(body.max_tokens)
      : 4096;

  return {
    model: body.model,
    max_tokens: maxTokens,
    temperature: typeof body.temperature === 'number' ? body.temperature : undefined,
    stream: body.stream === true,
    thinking:
      (body as { thinking?: unknown }).thinking &&
      typeof (body as { thinking?: unknown }).thinking === 'object'
        ? (body as { thinking?: unknown }).thinking
        : undefined,
    ...(converted.system ? { system: converted.system } : {}),
    messages: converted.messages,
    ...(tools ? { tools } : {}),
    ...(toolChoice ? { tool_choice: toolChoice } : {}),
  };
};

const createAnthropicStreamResponse = (
  stream: AsyncIterable<unknown>,
  created: number,
  model: string,
  onDone: () => void
) => {
  const pendingTools = new Map<number, { id?: string; name?: string; arguments: string; started: boolean }>();
  let promptTokens = 0;
  let completionTokens = 0;

  const makeChunk = (delta: Record<string, unknown>, finishReason: CompletionFinishReason = null) =>
    ({
      id: `chatcmpl-${Date.now()}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta, finish_reason: finishReason }],
      usage:
        promptTokens || completionTokens
          ? {
              prompt_tokens: promptTokens,
              completion_tokens: completionTokens,
              total_tokens: promptTokens + completionTokens,
            }
          : undefined,
    }) as unknown;

  const iterable = {
    async *[Symbol.asyncIterator]() {
      try {
        for await (const streamEvent of stream) {
          const event = streamEvent as any;
          if (!event || typeof event !== 'object') continue;

          if (event?.type === 'message_start') {
            promptTokens = Number(event?.message?.usage?.input_tokens || 0);
            continue;
          }
          if (event?.type === 'content_block_start') {
            const block = event?.content_block;
            if (block?.type === 'tool_use') {
              pendingTools.set(Number(event.index || 0), {
                id: typeof block.id === 'string' ? block.id : getNanoid(),
                name: typeof block.name === 'string' ? block.name : '',
                arguments: '',
                started: false,
              });
            }
            continue;
          }
          if (event?.type === 'content_block_delta') {
            const deltaType = event?.delta?.type;
            if (deltaType === 'text_delta' && typeof event?.delta?.text === 'string') {
              yield makeChunk({ content: event.delta.text });
              continue;
            }
            if (deltaType === 'thinking_delta' && typeof event?.delta?.thinking === 'string') {
              yield makeChunk({ reasoning_content: event.delta.thinking });
              continue;
            }
            if (deltaType === 'input_json_delta') {
              const index = Number(event.index || 0);
              const tool = pendingTools.get(index);
              if (!tool) continue;
              const partial = String(event?.delta?.partial_json || '');
              tool.arguments += partial;
              const toolDelta = tool.started
                ? {
                    tool_calls: [
                      {
                        index,
                        function: { arguments: partial },
                      },
                    ],
                  }
                : {
                    tool_calls: [
                      {
                        index,
                        id: tool.id,
                        type: 'function',
                        function: {
                          name: tool.name || '',
                          arguments: partial,
                        },
                      },
                    ],
                  };
              tool.started = true;
              pendingTools.set(index, tool);
              yield makeChunk(toolDelta);
            }
            continue;
          }
          if (event?.type === 'message_delta') {
            completionTokens = Number(event?.usage?.output_tokens || completionTokens || 0);
            const finishReason = toAnthropicFinishReason(event?.delta?.stop_reason);
            if (finishReason) {
              yield makeChunk({}, finishReason);
            }
            continue;
          }
          if (event?.type === 'error') {
            yield ({
              error: event?.error || event,
              choices: [{ delta: {}, finish_reason: 'error' }],
            } as unknown);
          }
        }
      } finally {
        onDone();
      }
    },
  };

  return iterable;
};

const createAnthropicChatCompletion = async ({
  baseURL, apiKey: key, body, timeout = 600000, signal: callerSignal,
}: NativeRequest) => {
  const apiKey = key.trim();
  const rawBaseUrl = baseURL.trim();
  if (!rawBaseUrl) {
    throw new Error('Anthropic 协议模型缺少 baseUrl 配置');
  }
  if (!apiKey) {
    throw new Error('Anthropic 协议模型缺少 key 配置');
  }

  const baseUrl = rawBaseUrl.replace(/\/$/, '');
  const requestBody = createAnthropicRequestBody(body);
  const client = new Anthropic({
    apiKey,
    baseURL: baseUrl,
    timeout,
    maxRetries: 2,
    defaultHeaders: { 'anthropic-version': '2023-06-01' },
  });
  const controller = new AbortController();
  const signal = callerSignal ? AbortSignal.any([callerSignal, controller.signal]) : controller.signal;
  const timer = setTimeout(() => controller.abort(), timeout);
  let keepTimerForStream = false;

  try {
    if (requestBody.stream) {
      const stream = (await client.messages.create(
        requestBody as any,
        {
          signal,
          timeout,
        }
      )) as unknown as AsyncIterable<unknown>;
      keepTimerForStream = true;
      const streamResponse = createAnthropicStreamResponse(
        stream,
        Math.floor(Date.now() / 1000),
        body.model,
        () => clearTimeout(timer)
      ) as AsyncIterable<ChatCompletionChunk>;
      return {
        response: streamResponse,
        isStreamResponse: true as const,
      };
    }

    const json = (await client.messages.create(requestBody as any, {
      signal,
      timeout,
    })) as any;
    const text = Array.isArray(json?.content)
      ? json.content
          .filter((item: any) => item?.type === 'text' && typeof item?.text === 'string')
          .map((item: any) => item.text)
          .join('\n')
      : '';
    const reasoning = Array.isArray(json?.content)
      ? json.content
          .filter((item: any) => item?.type === 'thinking' && typeof item?.thinking === 'string')
          .map((item: any) => item.thinking)
          .join('\n')
      : '';
    const toolCalls = Array.isArray(json?.content)
      ? json.content
          .filter((item: any) => item?.type === 'tool_use')
          .map((item: any) => ({
            id: typeof item.id === 'string' && item.id ? item.id : getNanoid(),
            type: 'function',
            function: {
              name: typeof item.name === 'string' ? item.name : '',
              arguments: JSON.stringify(item.input || {}),
            },
          }))
      : [];

    const completion = {
      id: json?.id || `chatcmpl-${Date.now()}`,
      object: 'chat.completion',
      created: Math.floor(Date.now() / 1000),
      model: body.model,
      choices: [
        {
          index: 0,
          message: {
            role: 'assistant',
            content: text,
            ...(reasoning ? { reasoning_content: reasoning } : {}),
            ...(toolCalls.length ? { tool_calls: toolCalls } : {}),
          },
          finish_reason: toAnthropicFinishReason(json?.stop_reason),
        },
      ],
      usage: {
        prompt_tokens: Number(json?.usage?.input_tokens || 0),
        completion_tokens: Number(json?.usage?.output_tokens || 0),
        total_tokens:
          Number(json?.usage?.input_tokens || 0) + Number(json?.usage?.output_tokens || 0),
      },
    } as unknown as ChatCompletion;

    return {
      response: completion,
      isStreamResponse: false as const,
    };
  } finally {
    if (!keepTimerForStream) {
      clearTimeout(timer);
    }
  }
};

const toGoogleTools = (tools?: ChatCompletionTool[]) => {
  if (!Array.isArray(tools) || tools.length === 0) return undefined;
  const declarations = tools
    .filter((tool) => tool?.type === 'function' && tool.function)
    .map((tool) => ({
      name: tool.function.name,
      description: tool.function.description || '',
      parametersJsonSchema:
        tool.function.parameters && typeof tool.function.parameters === 'object'
          ? tool.function.parameters
          : { type: 'object', properties: {} },
    }));
  if (declarations.length === 0) return undefined;
  return [{ functionDeclarations: declarations }];
};

const toGoogleToolConfig = (toolChoice: unknown, hasTools: boolean) => {
  if (!hasTools) return undefined;
  if (toolChoice === 'required') {
    return {
      functionCallingConfig: {
        mode: 'ANY',
      },
    };
  }
  if (typeof toolChoice === 'object' && toolChoice) {
    const fnName = (toolChoice as { function?: { name?: unknown } }).function?.name;
    if (typeof fnName === 'string' && fnName.trim()) {
      return {
        functionCallingConfig: {
          mode: 'ANY',
          allowedFunctionNames: [fnName.trim()],
        },
      };
    }
  }
  return {
    functionCallingConfig: {
      mode: 'AUTO',
    },
  };
};

const toGoogleMessages = (messages: ChatCompletionMessageParam[]) => {
  const safeMessages = sanitizeToolResultMessagesForProvider(messages);
  const systemParts: string[] = [];
  const output: Array<{ role: 'user' | 'model'; parts: Array<Record<string, unknown>> }> = [];
  const toolNameByCallId = new Map<string, string>();

  const pushMessage = (role: 'user' | 'model', parts: Array<Record<string, unknown>>) => {
    if (parts.length === 0) return;
    output.push({ role, parts });
  };

  safeMessages.forEach((message) => {
    if (!message || typeof message !== 'object') return;
    if (message.role === 'system') {
      const text = toAnthropicText((message as { content?: unknown }).content);
      if (text.trim()) systemParts.push(text);
      return;
    }
    if (message.role === 'user') {
      const text = toAnthropicText((message as { content?: unknown }).content);
      pushMessage('user', text ? [{ text }] : []);
      return;
    }
    if (message.role === 'assistant') {
      const parts: Array<Record<string, unknown>> = [];
      const text = toAnthropicText((message as { content?: unknown }).content);
      if (text) parts.push({ text });
      const toolCalls = (message as { tool_calls?: ChatCompletionMessageToolCall[] }).tool_calls;
      if (Array.isArray(toolCalls)) {
        toolCalls.forEach((call) => {
          const id = typeof call?.id === 'string' ? call.id : '';
          const name = typeof call?.function?.name === 'string' ? call.function.name : 'tool';
          if (id) toolNameByCallId.set(id, name);
          parts.push({
            functionCall: {
              name,
              args: parseToolInput(call?.function?.arguments),
            },
          });
        });
      }
      pushMessage('model', parts);
      return;
    }
    if (message.role === 'tool') {
      const toolCallId =
        typeof (message as { tool_call_id?: unknown }).tool_call_id === 'string'
          ? ((message as { tool_call_id?: string }).tool_call_id as string)
          : '';
      if (!toolCallId) return;
      const name = toolNameByCallId.get(toolCallId) || 'tool';
      const text = toAnthropicText((message as { content?: unknown }).content);
      let responsePayload: unknown = { result: text };
      if (text.trim()) {
        try {
          responsePayload = JSON.parse(text);
        } catch {
          responsePayload = { result: text };
        }
      }
      pushMessage('user', [
        {
          functionResponse: {
            name,
            response: responsePayload,
          },
        },
      ]);
    }
  });

  return {
    systemInstruction: systemParts.join('\n\n').trim(),
    contents: output,
  };
};

const createGoogleStreamResponse = (
  stream: AsyncIterable<unknown>,
  created: number,
  model: string,
  onDone: () => void
) => {
  const emittedCalls = new Set<string>();
  let usage: { prompt_tokens: number; completion_tokens: number; total_tokens: number } | undefined;
  const makeChunk = (delta: Record<string, unknown>, finishReason: CompletionFinishReason = null) =>
    ({
      id: `chatcmpl-${Date.now()}`,
      object: 'chat.completion.chunk',
      created,
      model,
      choices: [{ index: 0, delta, finish_reason: finishReason }],
      ...(usage ? { usage } : {}),
    }) as unknown;

  const iterable = {
    async *[Symbol.asyncIterator]() {
      let finalReason: CompletionFinishReason = null;
      try {
        for await (const rawChunk of stream) {
          const chunk = rawChunk as any;
          const usageMetadata = chunk?.usageMetadata;
          if (usageMetadata) {
            const promptTokens = Number(usageMetadata.promptTokenCount ?? usage?.prompt_tokens ?? 0);
            const completionTokens = Number(usageMetadata.candidatesTokenCount ?? 0)
              + Number(usageMetadata.thoughtsTokenCount ?? 0);
            usage = {
              prompt_tokens: promptTokens,
              completion_tokens: completionTokens,
              total_tokens: Number(usageMetadata.totalTokenCount ?? promptTokens + completionTokens),
            };
          }
          const text = typeof chunk?.text === 'string' ? chunk.text : '';
          if (text) yield makeChunk({ content: text });

          const functionCalls = Array.isArray(chunk?.functionCalls) ? chunk.functionCalls : [];
          for (const [position, call] of functionCalls.entries()) {
            const name = typeof call?.name === 'string' ? call.name : '';
            if (!name) continue;
            const args = JSON.stringify(call?.args && typeof call.args === 'object' ? call.args : {});
            const key = typeof call.id === 'string' && call.id ? call.id : `${position}:${name}:${args}`;
            if (emittedCalls.has(key)) continue;
            const index = emittedCalls.size;
            emittedCalls.add(key);
            yield makeChunk({
              tool_calls: [{
                index,
                id: typeof call.id === 'string' && call.id ? call.id : getNanoid(),
                type: 'function',
                function: { name, arguments: args },
              }],
            });
          }

          const reason =
            chunk?.candidates?.[0]?.finishReason ??
            chunk?.finishReason ??
            chunk?.candidates?.[0]?.finish_reason;
          const mapped = toGoogleFinishReason(reason);
          if (mapped) finalReason = mapped;
        }
        yield makeChunk({}, emittedCalls.size > 0 ? 'tool_calls' : finalReason || 'stop');
      } finally {
        onDone();
      }
    },
  };

  return iterable;
};

const createGoogleChatCompletion = async ({
  baseURL, apiKey: key, body, timeout = 600000, signal: callerSignal,
}: NativeRequest) => {
  const apiKey = key.trim();
  const rawBaseUrl = baseURL.trim();
  if (!apiKey) {
    throw new Error('Google 协议模型缺少 key 配置');
  }

  const controller = new AbortController();
  const signal = callerSignal ? AbortSignal.any([callerSignal, controller.signal]) : controller.signal;
  const timer = setTimeout(() => controller.abort(), timeout);
  let keepTimerForStream = false;

  const client = new GoogleGenAI({
    apiKey,
    httpOptions: {
      ...(rawBaseUrl ? { baseUrl: rawBaseUrl } : {}),
      timeout,
    } as any,
  } as any);

  const converted = toGoogleMessages(Array.isArray(body.messages) ? body.messages : []);
  const googleTools = toGoogleTools(body.tools);
  const requestConfig: Record<string, unknown> = {
    abortSignal: signal,
    temperature: typeof body.temperature === 'number' ? body.temperature : undefined,
    topP: typeof body.top_p === 'number' ? body.top_p : undefined,
    maxOutputTokens:
      typeof body.max_tokens === 'number' && Number.isFinite(body.max_tokens) && body.max_tokens > 0
        ? Math.floor(body.max_tokens)
        : undefined,
    stopSequences: Array.isArray(body.stop)
      ? body.stop
      : typeof body.stop === 'string'
      ? [body.stop]
      : undefined,
    ...(converted.systemInstruction ? { systemInstruction: converted.systemInstruction } : {}),
    ...(googleTools
      ? {
          tools: googleTools,
          toolConfig: toGoogleToolConfig((body as { tool_choice?: unknown }).tool_choice, true),
        }
      : {}),
  };

  const params = {
    model: body.model,
    contents: converted.contents,
    config: Object.fromEntries(
      Object.entries(requestConfig).filter(([, value]) => value !== undefined && value !== null)
    ),
  };

  try {
    if (body.stream) {
      const stream = (await (client.models as any).generateContentStream(params)) as AsyncIterable<unknown> & {
        [key: string]: unknown;
      };
      keepTimerForStream = true;
      const streamResponse = createGoogleStreamResponse(
        stream,
        Math.floor(Date.now() / 1000),
        body.model,
        () => clearTimeout(timer)
      ) as AsyncIterable<ChatCompletionChunk>;
      return {
        response: streamResponse,
        isStreamResponse: true as const,
      };
    }

    const json = (await (client.models as any).generateContent(params)) as any;
    const text = typeof json?.text === 'string' ? json.text : '';
    const functionCalls = Array.isArray(json?.functionCalls) ? json.functionCalls : [];
    const toolCalls = functionCalls
      .map((call: any) => {
        const name = typeof call?.name === 'string' ? call.name : '';
        if (!name) return null;
        return {
          id: getNanoid(),
          type: 'function',
          function: {
            name,
            arguments: JSON.stringify(
              call?.args && typeof call.args === 'object' ? call.args : {}
            ),
          },
        };
      })
      .filter(Boolean);

    const usageMeta = json?.usageMetadata || {};
    const completion = {
      id: `chatcmpl-${Date.now()}`,
      object: 'chat.completion',
      created: Math.floor(Date.now() / 1000),
      model: body.model,
      choices: [
        {
          index: 0,
          message: {
            role: 'assistant',
            content: text,
            ...(toolCalls.length ? { tool_calls: toolCalls } : {}),
          },
          finish_reason: toGoogleFinishReason(
            json?.candidates?.[0]?.finishReason || json?.finishReason
          ),
        },
      ],
      usage: {
        prompt_tokens: Number(usageMeta?.promptTokenCount || 0),
        completion_tokens: Number(usageMeta?.candidatesTokenCount || 0),
        total_tokens:
          Number(usageMeta?.totalTokenCount || 0) ||
          Number(usageMeta?.promptTokenCount || 0) +
            Number(usageMeta?.candidatesTokenCount || 0),
      },
    } as unknown as ChatCompletion;

    return {
      response: completion,
      isStreamResponse: false as const,
    };
  } finally {
    if (!keepTimerForStream) {
      clearTimeout(timer);
    }
  }
};
