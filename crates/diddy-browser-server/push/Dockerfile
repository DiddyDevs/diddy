FROM node:24-bookworm-slim
WORKDIR /app
COPY package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY gateway.js test.mjs ./
RUN node --test test.mjs
USER node
EXPOSE 8081
CMD ["node", "gateway.js"]
