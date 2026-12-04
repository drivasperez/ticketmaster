# Install tk from this checkout
local-install:
    cargo install --path .

# Build the website into site/dist
build-site:
    ./site/build.sh

# Serve the website locally
serve-site:
    npx serv site/dist

# Deploy the website to ticketmaster.drpz.xyz
deploy-site: build-site
    cd site && npx wrangler deploy
