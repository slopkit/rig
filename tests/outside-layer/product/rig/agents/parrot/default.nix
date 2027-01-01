{ layers, ... }:
{
  agent = {
    name = "parrot";
    description = "Composes the product's layer and two of rig's.";
    compose = [
      layers.deepseek
      layers.parrot
    ];
    services.parrot.env.PARROT_NAME = "Polly";
    triggers.squawk = {
      provider = "parrot";
      kind = "squawk";
      prompt = ./prompts/squawk.md;
      session = "{{payload.id}}";
    };
  };
}
