FROM node:22-slim

WORKDIR /app

COPY package.json ./
COPY src ./src

RUN mkdir -p /app/data

ENV PORT=8787
EXPOSE 8787

CMD ["node", "src/index.js"]