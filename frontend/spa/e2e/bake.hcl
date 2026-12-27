# On top of deploy/backend/compose.yaml and compose.build.yaml, for the exit tests and the
# release: the images, left in Docker, and the files of kura-cli's release, built in one go.
# Bake runs from deploy/backend, which the paths start at.
group "default" {
  targets = ["api", "codec", "kura-cli"]
}

target "api" {
  output = ["type=docker"]
}

target "codec" {
  output = ["type=docker"]
}

target "kura-cli" {
  context    = "../.."
  dockerfile = "deploy/backend/Dockerfile"
  target     = "kura-cli"
  output     = ["type=local,dest=../../target/kura-cli"]
}
