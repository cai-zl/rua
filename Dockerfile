# 构建参数 FEATURES：追加的 cargo feature（默认只编译 default = std + rt）
# 可用：archive http http-client http-server socket mq cache redis db mysql pgsql sqlite ws
#（db = mysql+pgsql+sqlite、http = http-client+http-server，可单独拆开传，逗号或空格分隔）
# tag 规范：rua[-<feature>...]，多 feature 用 - 连接；默认构建为 rua:latest
#   docker build -t rua:latest .                                              # 默认（std+rt）
#   docker build --build-arg FEATURES=http-server -t rua-http-server:latest .
#   docker build --build-arg FEATURES="http,mq,db" -t rua-http-mq-db:latest .
#   docker build --build-arg FEATURES=all -t rua-all:latest                   # 等价 --all-features
# shortcut: 不支持 --no-default-features，需要时改两处 RUN 行
# builder 用 musl：产物为全静态二进制（musl 目标默认 crt-static），运行时可以是 alpine/scratch
FROM rust:1-alpine AS build
ARG FEATURES=""
WORKDIR /src
# 先用空 main 只编译依赖：源码改动不会重编依赖层
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
 && if [ "$FEATURES" = all ]; then cargo build --release --all-features; else cargo build --release --features "$FEATURES"; fi
COPY . .
# touch: 桩构建的产物比上下文里的源码 mtime 新, cargo 会误判 bin 已最新而跳过重编, 镜像里留下的是桩
RUN touch src/main.rs && if [ "$FEATURES" = all ]; then cargo build --release --all-features; else cargo build --release --features "$FEATURES"; fi

FROM alpine:3
RUN apk add --no-cache ca-certificates
COPY --from=build /src/target/release/rua /usr/local/bin/rua
WORKDIR /app
ENTRYPOINT ["/usr/local/bin/rua"]
# docker run -v "$PWD:/app" rua lua task.lua
