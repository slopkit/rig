# The public Rig image repository, https://repo.slopkit.dev: a Garage website
# bucket that `rig publish` (CI job `publish-images`) fills with layer and agent
# images, cards and catalog.json. Push owns the bucket, its ingress and the
# CORS headers; it uploads nothing (`staticUpload = false`), so a deploy never
# touches published images. The bucket is named after the domain, so Push
# adopts the existing bucket with its objects.
#
# `rig publish` uses the key Push creates for the bucket: the agentix Secret
# slopkit-rig-repo/slopkit-rig-repo-s3, copied into this project's masked
# AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY CI variables and used against the
# public S3 API https://s3.slopkit.dev (the Secret's endpoint is in-cluster).
# If that key is ever rotated, update the CI variables too.
{
  app = {
    name = "slopkit-rig-repo";
    type = "static";
    domain = "repo.slopkit.dev";
    staticUpload = false;
    # rig.slopkit.dev's "Discover new agents" strip reads catalog.json from the
    # browser. Everything here is public-read, so any origin may read it.
    cors.enable = true;
  };
}
