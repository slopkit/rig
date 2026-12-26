#!/usr/bin/env python3
"""ACP service that judges one held Heckle comment per `session/prompt`.

The prompt is the webhook's raw JSON body, whose signature the runtime has
already checked. The comment inside it is still hostile. The model gets it as
one JSON value, has no tools, and answers with a verdict; anything that is not
exactly a verdict becomes `leave`. This process, never the model, checks the
callback URL, signs the verdict and posts it.
"""

import hashlib
import hmac
import http.client
import json
import os
import re
import sys
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
ORIGIN = os.environ["HECKLE_ORIGIN"].rstrip("/")
CALLBACK_SECRET = os.environ["HECKLE_CALLBACK_SECRET"].encode()
with open(os.path.join(HERE, "model.json"), encoding="utf-8") as config:
    MODEL = json.load(config)
MODEL_KEY = os.environ[MODEL["apiKeyEnv"]]
with open(os.path.join(HERE, "instructions.md"), encoding="utf-8") as text:
    INSTRUCTIONS = text.read()

ACTIONS = ("release", "hide", "leave")
MODEL_SECONDS = 20
MODEL_REPLY_BYTES = 256 * 1024
CALLBACK_SECONDS = 5
CALLBACK_RETRY_DELAY_SECONDS = 1
MAX_REASON = 300
SESSION = "heckle-moderator"

# urlopen reports a refused connection, a timeout and an HTTP error status as
# OSError, and bad JSON or UTF-8 as ValueError.
REQUEST_ERRORS = (OSError, ValueError, http.client.HTTPException)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """A redirect would carry a signed verdict or the model key elsewhere."""

    def redirect_request(self, *args):
        return None


HTTP = urllib.request.build_opener(NoRedirect)


def log(line):
    sys.stderr.write(line + "\n")
    sys.stderr.flush()


def request(url, body, headers):
    return urllib.request.Request(url, data=body, method="POST", headers={
        "content-type": "application/json", "user-agent": "rig-heckle-moderator", **headers})


# --- the webhook -------------------------------------------------------------


def text_field(payload, name):
    value = payload.get(name)
    if value is not None and not isinstance(value, str):
        raise ValueError("%s is not a string" % name)
    return value


def comment_id(payload):
    value = payload.get("id")
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", value):
        raise ValueError("id is not a short plain string")
    return value


def callback_url(payload):
    url = payload.get("callback_url")
    # The slash ends the authority, so nothing can extend or replace the host.
    if not isinstance(url, str) or not url.startswith(ORIGIN + "/") or not re.fullmatch(r"[!-~]+", url):
        raise ValueError("callback_url is not on %s" % ORIGIN)
    return url


def material(payload):
    """What the model may see: no id, no callback URL, no field we do not know."""
    comment = text_field(payload, "body")
    if not comment:
        raise ValueError("body is empty")
    reasons = payload.get("reasons") or []
    if not isinstance(reasons, list) or not all(isinstance(reason, str) for reason in reasons):
        raise ValueError("reasons is not a list of strings")
    return {
        "site": text_field(payload, "site"),
        "page": text_field(payload, "page"),
        "page_title": text_field(payload, "page_title"),
        "held_because": reasons,
        "author_name": text_field(payload, "author_name"),
        "in_reply_to": text_field(payload, "parent_body"),
        "comment": comment,
    }


# --- the model ---------------------------------------------------------------


def ask_model(facts):
    body = json.dumps({
        "model": MODEL["model"],
        "messages": [
            {"role": "system", "content": INSTRUCTIONS},
            {"role": "user", "content": json.dumps(facts, ensure_ascii=False)},
        ],
        "response_format": {"type": "json_object"},
        # DeepSeek reasons by default; a verdict this short does not need it.
        "thinking": {"type": "disabled"},
        "temperature": 0,
        "max_tokens": 400,
        "stream": False,
    }).encode()
    deadline = time.monotonic() + MODEL_SECONDS
    call = request(MODEL["baseURL"].rstrip("/") + "/chat/completions", body,
                   {"authorization": "Bearer " + MODEL_KEY})
    reply = b""
    with HTTP.open(call, timeout=MODEL_SECONDS) as response:
        # A busy DeepSeek keeps the connection open with blank lines, which
        # the socket timeout never notices.
        while part := response.read1(65536):
            reply += part
            if time.monotonic() > deadline:
                raise TimeoutError("the model took more than %d s" % MODEL_SECONDS)
            if len(reply) > MODEL_REPLY_BYTES:
                raise ValueError("the model's reply is too long")
    return json.loads(reply)


def unique_keys(pairs):
    found = dict(pairs)
    if len(found) != len(pairs):
        raise ValueError("a key appears twice")
    return found


def parse_verdict(reply):
    """The verdict in a chat completion, or ValueError for anything else."""
    try:
        choice, = reply["choices"]
        message = choice["message"]
        finished, tool_calls, content = choice["finish_reason"], message.get("tool_calls"), message["content"]
    except (KeyError, TypeError, AttributeError) as error:
        raise ValueError("not a chat completion") from error
    if finished != "stop" or tool_calls or not isinstance(content, str):
        raise ValueError("the model did not finish an answer")
    verdict = json.loads(content, object_pairs_hook=unique_keys)
    if not isinstance(verdict, dict) or set(verdict) != {"action", "confidence", "reason"}:
        raise ValueError("not exactly action, confidence and reason")
    action, confidence, reason = verdict["action"], verdict["confidence"], verdict["reason"]
    if not isinstance(action, str) or action not in ACTIONS:
        raise ValueError("unknown action")
    # `type`, because True is an int. NaN fails the range.
    if type(confidence) not in (int, float) or not 0 <= confidence <= 1:
        raise ValueError("confidence is not between 0 and 1")
    if not isinstance(reason, str) or not reason.strip() or len(reason) > MAX_REASON or not reason.isprintable():
        raise ValueError("reason is not one short line")
    return verdict


def judge(payload):
    try:
        return parse_verdict(ask_model(material(payload)))
    except REQUEST_ERRORS as error:
        log("no verdict from the model: %s: %s" % (type(error).__name__, error))
        return {"action": "leave", "confidence": 0, "reason": "The moderation agent gave no usable answer."}


# --- the callback ------------------------------------------------------------


def post_verdict(url, verdict):
    body = json.dumps(verdict).encode()
    for attempt in (1, 2):
        timestamp = str(int(time.time()))
        signature = hmac.new(CALLBACK_SECRET, timestamp.encode() + b"." + body, hashlib.sha256).hexdigest()
        call = request(url, body, {
            "x-heckle-timestamp": timestamp, "x-heckle-signature": "sha256=" + signature})
        try:
            with HTTP.open(call, timeout=CALLBACK_SECONDS):
                return
        except REQUEST_ERRORS as error:
            log("callback attempt %d failed: %s: %s" % (attempt, type(error).__name__, error))
        if attempt == 1:
            time.sleep(CALLBACK_RETRY_DELAY_SECONDS)
    raise OSError("Heckle did not take the verdict")


# --- ACP on stdio ------------------------------------------------------------


def send(message):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
    sys.stdout.flush()


def moderate(text):
    payload = json.loads(text)
    if not isinstance(payload, dict):
        raise ValueError("the webhook body is not an object")
    # Before the model call: a verdict nobody may receive is not worth one.
    comment, url = comment_id(payload), callback_url(payload)
    # The signed id ties the verdict to its comment. It is the webhook's, so
    # the model can neither pick nor change it.
    verdict = {"id": comment, **judge(payload)}
    post_verdict(url, verdict)
    send({"method": "session/update", "params": {"sessionId": SESSION, "update": {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": "%(action)s (%(confidence)s): %(reason)s" % verdict}}}})
    return {"stopReason": "end_turn"}


def handle(method, params):
    if method == "initialize":
        return {"protocolVersion": 1, "agentCapabilities": {},
                "agentInfo": {"name": SESSION, "version": "0.1.0"}}
    if method == "session/new":
        return {"sessionId": SESSION}
    if method == "session/prompt":
        return moderate("".join(block["text"] for block in params["prompt"] if block["type"] == "text"))
    raise ValueError("method not found: %s" % method)


for line in sys.stdin:
    message = json.loads(line)
    # Notifications (session/cancel) need no answer; every turn is short.
    if "id" not in message or "method" not in message:
        continue
    try:
        send({"id": message["id"], "result": handle(message["method"], message.get("params"))})
    except REQUEST_ERRORS as error:
        log("%s failed: %s" % (message["method"], error))
        send({"id": message["id"], "error": {"code": -32000, "message": str(error)}})
