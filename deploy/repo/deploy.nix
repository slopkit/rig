# The public Rig image repository, https://repo.slopkit.dev: a Garage website
# bucket that `rig publish` (CI job `publish-images`) fills with layer and agent
# images, cards and catalog.json. Push owns the bucket, its ingress and the
# CORS headers; it uploads nothing (`staticUpload = false`), so a deploy never
# touches published images. The bucket is named after the domain, so Push
# adopts the existing bucket with its objects.
#
# `rig publish` keeps its own key (the AWS_* CI variables, against
# https://s3.slopkit.dev); the key Push creates for the bucket is unused.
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
