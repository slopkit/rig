# Hunt agent — writes and runs end-to-end tests with SlopKit Hunt.
{ lib, layers, ... }:
{
  agent = {
    name = "hunt";
    description = "End-to-end test agent: hunt CLI and skill, decoy and jetlag CLIs, node and bun, a browser.";
    compose = [ layers."secret-guard" layers.shell layers.git layers.hunt layers.decoy layers.jetlag ];
  };
}
