{ variables, ... }:
{
  app = {
    name = "slopkit-rig";
    type = "dockerfile";
    domain = "relay.rig.slopkit.dev";

    env = {
      RIG_RUNTIME_PLAIN = "1";
      RIG_RUNTIME_PORT = "80";
      RIG_RUNTIME_TOKEN = variables.RIG_RUNTIME_TOKEN;
      RIG_DATA_DIR = "/data";
    };

    storage.enable = true;
    storage.size = "20Gi";
    storage.path = "/data";

    resources = {
      cpu = "1";
      memory = "2Gi";
    };

    replicas = 1;

    components.relay = {
      dockerfile = "Dockerfile";
      port = 80;
      prefix = [ "/" ];
      healthPath = "/healthz";
      storage.enable = true;
      storage.size = "20Gi";
      storage.path = "/data";
    };
  };
}
