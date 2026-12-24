# syntax=docker/dockerfile:1
FROM node:24-alpine@sha256:deb5d6677935319519001805859a80efb24b45a7e9e291f574809f3b938eba6f AS build
WORKDIR /src
COPY frontend/package.json frontend/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --ignore-scripts
COPY frontend .
RUN npm run build

FROM nginxinc/nginx-unprivileged:stable-alpine@sha256:f5116ed4606f3eb015dd4a8e28cb9b351476dc0ad4bc6e9f93b19cec130cdf03 AS nginx
USER root
# Upstream rebuilds lag behind published fixes. The scan in scripts/check-supply-chain.ps1 verifies the result.
# The base pins its nginx packages, so they are replaced by the current signed ones from nginx.org.
RUN apk upgrade --no-cache \
    && . /etc/os-release \
    && apk del --no-cache $(grep -oE "^nginx-module-[a-z-]+" /etc/apk/world) \
    && apk add --no-cache --repository "https://nginx.org/packages/alpine/v${VERSION_ID%.*}/main" "nginx>=1.30.9"
USER 101

FROM nginx AS edge
COPY deploy/nginx/edge.conf /etc/nginx/conf.d/default.conf
COPY deploy/nginx/edge-admin.conf /etc/nginx/conf.d/

FROM nginx AS frontend
COPY deploy/nginx/frontend.conf /etc/nginx/conf.d/default.conf
COPY deploy/nginx/frontend-admin.conf /etc/nginx/conf.d/
COPY --from=build /src/dist /usr/share/nginx/html
HEALTHCHECK --interval=10s --timeout=3s --start-period=5s --retries=3 CMD ["wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8080/nginx-health"]
