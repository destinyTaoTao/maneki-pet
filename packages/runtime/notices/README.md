# 随包 Node 许可

`Node-v24.12.0-LICENSE` 原样保留 [Node.js 官方 v24.12.0 LICENSE](https://github.com/nodejs/node/blob/v24.12.0/LICENSE)，包含其第三方声明。Windows 预览固定分发该版本 x64 可执行文件。`build-runtime-bundle.mjs` 校验实际 Node 版本，复制完整许可到安装资源，并根据 Runtime 与客户端 CLI 的打包依赖生成第三方声明。升级 Node 时须同步此文件和发行版本约束。
