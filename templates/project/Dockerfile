# Adopter image contract (PLAN.md §Phase 7): your backend image is the
# framework image plus YOUR LOGIC.md. Nothing else to build — the agent
# loop, MCP client, JEV gate and response mapper ship in the base image.
#
# Pin the tag to the framework release you deploy ( Renovate keeps this fresh ).
ARG AGENT_BACKEND_IMAGE=ghcr.io/YOUR_ORG/agent-backend:v0.1.0

FROM ${AGENT_BACKEND_IMAGE}

# Your behavior source. The adapter reads it from LOGIC_PATH
# (default /app/logic/LOGIC.md) and freezes it into the prompt at startup.
COPY LOGIC.md /app/logic/LOGIC.md