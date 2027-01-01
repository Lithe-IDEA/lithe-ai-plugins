# macOS 系统框架链接声明

Linux 上的 Zig 提供 libSystem。这里的两个 TAPI 文件补充 native-tls 使用的 Security 和 CoreFoundation 公共符号。文件只参与链接，插件在 Mac 上加载系统框架。原生 macOS 构建使用本机 SDK。

符号取自五个插件原生通用后端的导入表。升级依赖遇到未解析符号时，在 macOS 上用 `node ../../shared/scripts/build-backend.mjs darwin` 构建各插件，对照以下命令的输出更新声明。两个架构的导入有差异时，按目标分别列出符号。

```sh
for arch in arm64 x86_64; do
  nm -um -arch "$arch" plugins/*/.artifacts/backend-darwin/backend | grep -E 'from (CoreFoundation|Security)' | sort -u
done
```
