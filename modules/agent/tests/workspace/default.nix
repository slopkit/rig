{ lib, layers ? { }, ... }:
let
  ref = name: layers.${name} or { inherit name; };
in
{
  base = { description = "base"; };
  notes = { description = "notes"; };
  git = { description = "git"; };
  gitlab = { compose = [ (ref "git") ]; description = "gitlab"; };
  agent = { agent.name = "notes"; agent.compose = [ (ref "notes") ]; };
  nestedAgent = { agent.name = "nested"; agent.compose = [ (ref "gitlab") ]; };
  missingAgent = { agent.name = "missing"; agent.compose = [ (ref "unknown") ]; };
  a = { compose = [ (ref "b") ]; };
  b = { compose = [ (ref "a") ]; };
  cycleAgent = { agent.name = "cycle"; agent.compose = [ (ref "a") ]; };
}
