export type EmptyTranscriptCopy = {
  title: string;
  description: string;
  processLogsHref?: string;
};

export function emptyTranscriptCopy(input: {
  wsPath: string;
  streamStatus: string;
  sessionStatus: string;
  sessionName: string;
  progress?: string;
}): EmptyTranscriptCopy {
  if (!input.wsPath) {
    return {
      title: "Can't load this session",
      description: "The transcript is missing a stream path.",
    };
  }
  if (/error|token/i.test(input.streamStatus)) {
    return {
      title: "Can't stream logs",
      description: input.streamStatus,
    };
  }
  if (input.sessionStatus === "creating") {
    const progress = input.progress?.trim();
    return {
      title: "Session is still starting",
      description: progress || "Pulling the image and preparing the root.",
      processLogsHref: `/sessions/${encodeURIComponent(input.sessionName)}#process`,
    };
  }
  if (/disconnected|retrying/i.test(input.streamStatus)) {
    return {
      title: "Stream disconnected",
      description: input.streamStatus,
    };
  }
  if (/connecting/i.test(input.streamStatus)) {
    return {
      title: "Connecting to the session",
      description: "Waiting for the live stream.",
    };
  }
  return {
    title: "No messages yet",
    description: "Session transcript appears here when the agent runs.",
  };
}
