{ variables, ... }:
{
  app = {
    name = "slopkit-rig";
    type = "dockerfile";
    domain = "rig-runtime.slopkit.dev";

    env = {
      RIG_RUNTIME_PLAIN = "1";
      RIG_RUNTIME_PORT = "80";
      RIG_RUNTIME_TOKEN = variables.RIG_RUNTIME_TOKEN;
      RIG_DATA_DIR = "/data";
    };

    storage.enable = true;
    storage.size = "20Gi";
    storage.path = "/data";

    replicas = 1;

    components.relay = {
      dockerfile = "Dockerfile";
      port = 80;
      prefix = [ "/" ];
      healthPath = "/healthz";
      privileged = true;
      storage.enable = true;
      storage.size = "20Gi";
      storage.path = "/data";
    };
  };
}
