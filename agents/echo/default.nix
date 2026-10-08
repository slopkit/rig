{ lib, layers, ... }:
{ agent = { name = "echo"; description = "Scripted echo agent for local UI work."; compose = [ layers.echo ]; }; }
