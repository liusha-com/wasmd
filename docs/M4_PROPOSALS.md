# M4 提案运行时设计

M4 在 MVP 真值解释器之上加入 bulk memory、多值与第一代引用类型提案，并继续要求执行入口只接受 `ValidatedModule`。

## 模块与生命周期

`DataMode` 区分 active 与 passive data segment，`ElementMode` 区分 active、passive 与 declarative element segment。实例化时 active segment 完成边界检查和复制后立即失效；passive segment 保留到 `memory.init`/`table.init` 或对应 drop 指令；declarative element segment 不进入运行时存储。DataCount 必须与 data section 一致，包含 data-index 指令时不可省略。

## 多值与引用

type-index block 使用完整函数类型，因此 block/loop/if 可以同时消费参数并产生多个结果。typed select 显式携带唯一值类型。`Value` 新增 `FuncRef` 与 `ExternRef`；`ExternReference` 包装线程安全的宿主对象并按身份比较，可通过 `downcast_ref` 恢复具体类型。

表支持 funcref 与 externref，并实现 get、set、size、grow、fill、copy、init 和 elem.drop。间接调用从 funcref 表中取得函数句柄，并继续执行精确函数类型检查。

## 数值与常量

解释器实现五种符号扩展指令和八种 saturating float-to-int 转换；NaN 转换为零，越界值钳制到目标整数边界。Extended constant expressions 支持 i32/i64 加减乘、先前定义的 immutable global、ref.null 与 ref.func。

完整官方 `.wast` 提案矩阵依赖 M8 的文本格式和脚本 harness；M4 当前由二进制正负测试、验证器测试、AST 执行测试以及真实二进制端到端测试覆盖。
