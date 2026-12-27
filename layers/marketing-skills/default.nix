# Layer: marketing-skills — eight pinned skills from coreyhaines31/marketingskills (MIT).
{ layers, ... }:
{
  description = "Marketing skills: product context, page copy, SEO audit, AI search, JSON-LD schema, site architecture and launch method (pinned).";

  # ai-seo's check-ai-crawlers.mjs is dependency-free but needs Node 18+.
  compose = [ layers.node ];

  # All eight directories are under skills/ upstream and share one fetch, so
  # bump rev and hash together.
  skills = [
    {
      name = "product-marketing";
      repo = "coreyhaines31/marketingskills";
      skill = "product-marketing";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
    {
      name = "copywriting";
      repo = "coreyhaines31/marketingskills";
      skill = "copywriting";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
    {
      name = "copy-editing";
      repo = "coreyhaines31/marketingskills";
      skill = "copy-editing";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
    {
      name = "seo-audit";
      repo = "coreyhaines31/marketingskills";
      skill = "seo-audit";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
    {
      name = "ai-seo";
      repo = "coreyhaines31/marketingskills";
      skill = "ai-seo";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
    {
      name = "schema";
      repo = "coreyhaines31/marketingskills";
      skill = "schema";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
    {
      name = "site-architecture";
      repo = "coreyhaines31/marketingskills";
      skill = "site-architecture";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
    {
      name = "launch";
      repo = "coreyhaines31/marketingskills";
      skill = "launch";
      rev = "52e78c716af775e50b80f72025413872aa0b09b5";
      hash = "sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=";
    }
  ];

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}
