# Layer: last30days — the pinned upstream research skill, yt-dlp, Python and
# the engine settings a headless session needs: the pure-Python engine instead
# of a binary downloaded at run time, no star prompt, and a config file that
# marks first-run setup as done.
{ layers, pkgs, ... }:
let
  # Hosts the engine's core lanes call at the pin: Hacker News, YouTube
  # (yt-dlp), Polymarket, Reddit, keyless web search and the optional Brave
  # API. Paid and third-party proxy hosts (ScrapeCreators, r.jina.ai,
  # api.ht-ml.app) stay out: keyless page fetches degrade without r.jina.ai.
  hosts = [
    "hn.algolia.com"
    "hacker-news.firebaseio.com"
    "news.ycombinator.com"
    "www.youtube.com"
    "youtubei.googleapis.com"
    "gamma-api.polymarket.com"
    "www.reddit.com"
    "reddit.com"
    "arctic-shift.photon-reddit.com"
    "html.duckduckgo.com"
    "www.startpage.com"
    "search.brave.com"
    "api.search.brave.com"
  ];
in
{
  description = "Last 30 days research: what people said about a public topic, product or discussion, from Hacker News, YouTube, Polymarket and keyless web search (pinned skill).";

  compose = [ layers.python ];

  packages = [ pkgs.yt-dlp ];

  # Pin the whole skill directory: the skill reads references/ and runs
  # scripts/ by path from SKILL_DIR.
  skills = [
    {
      name = "last30days";
      repo = "mvanhorn/last30days-skill";
      skill = "last30days";
      rev = "9e8da8e096b8c15d1e93406d649b7ca80a78f94c";
      hash = "sha256-Up7fRIAb+ktLF4tcsPBp//4Y4fHpLyFXhIi+jFG/GUw=";
    }
  ];

  secrets = {
    LAST30DAYS_ENGINE = {
      description = "Engine implementation: pure Python instead of downloading a prebuilt last30days-core binary";
      required = false;
      default = "python";
    };
    LAST30DAYS_NO_STAR_PROMPT = {
      description = "Never print the engine's one-time GitHub star prompt";
      required = false;
      default = "1";
    };
    # The engine refuses a symlinked .env, so a store file does not work: the
    # runtime writes the config as a regular 0600 file. The default stays one
    # line because materialize does not escape newlines in a TOML string.
    LAST30DAYS_CONFIG = {
      description = "last30days config file with first-run setup marked complete";
      required = false;
      secret = false;
      file = ".config/last30days/.env";
      mode = "0600";
      default = "SETUP_COMPLETE=true";
    };
    BRAVE_API_KEY = {
      description = "Optional Brave Search API key: uses the Brave API for the web lane instead of keyless scraping";
      required = false;
      secret = true;
    };
  };

  sandbox.network.allow = map (domain: { inherit domain; }) hosts;

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
