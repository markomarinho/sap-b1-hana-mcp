# Multi-stage build: compiles sap-b1-hana-mcp (Rust) + bundles the Node.js MS Teams bot
FROM rust:1-bookworm AS rust-builder
WORKDIR /build
COPY Cargo.toml ./
COPY metadata ./metadata
COPY src ./src
RUN cargo build --release

FROM node:20-bookworm-slim
WORKDIR /app

# Copy compiled Rust MCP server binary
COPY --from=rust-builder /build/target/release/sap-b1-hana-mcp /usr/local/bin/sap-b1-hana-mcp
COPY metadata /app/metadata

# Install Teams bot dependencies
COPY teams-bot/package.json ./teams-bot/
WORKDIR /app/teams-bot
RUN npm install --omit=dev

COPY teams-bot/src ./src
COPY teams-bot/user_roles.yaml.example ./user_roles.yaml.example

ENV PORT=3978
ENV MCP_BIN_PATH=/usr/local/bin/sap-b1-hana-mcp
ENV MCP_WORKDIR=/app
EXPOSE 3978

CMD ["node", "src/index.js"]
