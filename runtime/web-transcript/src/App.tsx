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
import { mergeFrames, type LogFrame } from "./merge-frames";

function wsUrl(path: string): string {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${location.host}${path}`;
}

export function App() {
  const path = new URLSearchParams(location.search).get("ws") ?? "";
  const [frames, setFrames] = useState<LogFrame[]>([]);
  const [status, setStatus] = useState(
    path ? "Connecting…" : "Missing ?ws= path",
  );

  useEffect(() => {
    if (!path) return;
    let closed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const connect = () => {
      const ws = new WebSocket(wsUrl(path));
      ws.onopen = () => {
        if (!closed) setStatus("Streaming live.");
      };
      ws.onclose = () => {
        if (closed) return;
        setStatus("Disconnected — retrying…");
        timer = setTimeout(connect, 2000);
      };
      ws.onerror = () => {
        if (!closed) setStatus("Stream error — check API token in Settings.");
      };
      ws.onmessage = (ev) => {
        let msg: { type?: string; frames?: LogFrame[]; stream?: string };
        try {
          msg = JSON.parse(String(ev.data));
        } catch {
          return;
        }
        if (msg.type === "backlog" && Array.isArray(msg.frames)) {
          setFrames(msg.frames);
        } else if (msg.type === "frame") {
          setFrames((prev) => [...prev, msg as LogFrame]);
        }
      };
    };
    connect();
    return () => {
      closed = true;
      if (timer) clearTimeout(timer);
    };
  }, [path]);

  const items = useMemo(() => mergeFrames(frames), [frames]);

  return (
    <div className="flex h-full flex-col">
      <Conversation className="h-full">
        <ConversationContent>
          {items.length === 0 ? (
            <ConversationEmptyState />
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
              const from = item.kind === "user" ? "user" : "assistant";
              const body =
                item.kind === "user" && item.text.startsWith("› ")
                  ? item.text.slice(2)
                  : item.text;
              return (
                <Message from={from} key={item.key}>
                  <MessageContent>
                    <MessageResponse>{body}</MessageResponse>
                  </MessageContent>
                </Message>
              );
            })
          )}
        </ConversationContent>
        <ConversationScrollButton />
      </Conversation>
      <p className="px-4 py-2 text-muted-foreground text-xs">{status}</p>
    </div>
  );
}
