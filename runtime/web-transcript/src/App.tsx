import { useEffect, useMemo, useState } from "react";
import {
  Conversation,
  ConversationContent,
  ConversationEmptyState,
  ConversationScrollButton,
} from "@/components/ai-elements/conversation";
import {
  Message,
  MessageContent,
  MessageResponse,
} from "@/components/ai-elements/message";
import {
  Reasoning,
  ReasoningContent,
  ReasoningTrigger,
} from "@/components/ai-elements/reasoning";
import {
  Tool,
  ToolContent,
  ToolHeader,
  ToolInput,
  ToolOutput,
} from "@/components/ai-elements/tool";
import type { ToolUIPart } from "ai";
import { openLogsWebSocket } from "../../src/web/logs-ws-client.ts";
import { emptyTranscriptCopy } from "./empty-transcript";
import { mergeFrames, userPromptNav, type LogFrame } from "./merge-frames";

function wsUrl(path: string): string {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${location.host}${path}`;
}

function jumpToPrompt(id: string) {
  document.getElementById(id)?.scrollIntoView({
    block: "start",
    behavior: "smooth",
  });
}

export function App() {
  const params = new URLSearchParams(location.search);
  const path = params.get("ws") ?? "";
  const sessionStatus = params.get("status") ?? "";
  const sessionName = params.get("name") ?? "";
  const progress = params.get("progress") ?? "";
  const token = params.get("token") ?? "";
  const [frames, setFrames] = useState<LogFrame[]>([]);
  const [status, setStatus] = useState(
    !path
      ? "Missing ?ws= path"
      : token !== "valid"
        ? "Stream error — check API token in Settings."
        : "Connecting…",
  );

  useEffect(() => {
    if (!path || token !== "valid") return;
    return openLogsWebSocket({
      url: wsUrl(path),
      WebSocket,
      onBacklog: (frames) => setFrames(frames as LogFrame[]),
      onFrame: (msg) => setFrames((prev) => [...prev, msg as LogFrame]),
      onStatus: setStatus,
    });
  }, [path, token]);

  const items = useMemo(() => mergeFrames(frames), [frames]);
  const prompts = useMemo(() => userPromptNav(items), [items]);
  const empty = emptyTranscriptCopy({
    wsPath: path,
    streamStatus: status,
    sessionStatus,
    sessionName,
    progress,
  });

  let promptIndex = 0;

  return (
    <div className="flex h-full min-h-0">
      {prompts.length > 0 && (
        <nav
          aria-label="Jump to prompt"
          className="flex w-44 shrink-0 flex-col gap-1 overflow-y-auto border-r border-border bg-card/60 p-2"
        >
          <p className="px-1 pb-1 font-medium text-[0.65rem] text-muted-foreground uppercase tracking-wider">
            Prompts
          </p>
          {prompts.map((prompt, index) => (
            <button
              className="rounded-md px-2 py-1.5 text-left text-xs leading-snug text-muted-foreground hover:bg-muted hover:text-foreground"
              key={prompt.id}
              onClick={() => jumpToPrompt(prompt.id)}
              type="button"
            >
              <span className="mr-1.5 font-mono text-[0.65rem] text-primary">
                {index + 1}
              </span>
              {prompt.preview}
            </button>
          ))}
        </nav>
      )}
      <div className="relative flex min-w-0 flex-1 flex-col">
        <Conversation className="h-full">
          <ConversationContent>
            {items.length === 0 ? (
              <ConversationEmptyState
                action={
                  empty.processLogsHref ? (
                    <a
                      className="text-sm font-medium text-primary underline-offset-4 hover:underline"
                      href={empty.processLogsHref}
                      target="_parent"
                    >
                      View process logs
                    </a>
                  ) : undefined
                }
                description={empty.description}
                title={empty.title}
              />
            ) : (
              items.map((item, index) => {
                if (item.kind === "thought") {
                  return (
                    <Reasoning
                      defaultOpen
                      isStreaming={index === items.length - 1}
                      key={item.key}
                    >
                      <ReasoningTrigger />
                      <ReasoningContent>{item.text}</ReasoningContent>
                    </Reasoning>
                  );
                }
                if (item.kind === "tool" && item.tool) {
                  const tool = item.tool;
                  const type = `tool-${tool.name}` as ToolUIPart["type"];
                  return (
                    <Tool
                      defaultOpen={
                        tool.state === "output-available" ||
                        tool.state === "output-error"
                      }
                      key={item.key}
                    >
                      <ToolHeader
                        state={tool.state}
                        title={tool.name}
                        type={type}
                      />
                      <ToolContent>
                        {tool.input !== undefined && (
                          <ToolInput input={tool.input} />
                        )}
                        <ToolOutput
                          errorText={tool.errorText}
                          output={tool.output}
                        />
                      </ToolContent>
                    </Tool>
                  );
                }
                if (item.kind === "user") {
                  const prompt = prompts[promptIndex++] ?? {
                    id: `prompt-${promptIndex}`,
                    preview: "",
                  };
                  const body = item.text.startsWith("› ")
                    ? item.text.slice(2)
                    : item.text;
                  return (
                    <Message
                      className="scroll-mt-3"
                      from="user"
                      id={prompt.id}
                      key={item.key}
                    >
                      <MessageContent>
                        <MessageResponse>{body}</MessageResponse>
                      </MessageContent>
                    </Message>
                  );
                }
                return (
                  <Message from="assistant" key={item.key}>
                    <MessageContent>
                      <MessageResponse>{item.text}</MessageResponse>
                    </MessageContent>
                  </Message>
                );
              })
            )}
          </ConversationContent>
          <ConversationScrollButton />
        </Conversation>
        <p className="pointer-events-none absolute right-3 bottom-2 rounded-md bg-background/80 px-2 py-1 text-muted-foreground text-[0.65rem]">
          {status}
        </p>
      </div>
    </div>
  );
}
