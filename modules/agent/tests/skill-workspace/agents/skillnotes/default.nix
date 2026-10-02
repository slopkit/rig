{ layers, ... }:
{
  name = "skillnotes";
  description = "composes a skills-only layer";
  compose = [ layers.added ];
}
