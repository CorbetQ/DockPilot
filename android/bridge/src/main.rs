//! Android creates services from DEX. Build only the Android framework adapter
//! here on the host. Session state and both callbacks live in notifications.rs.
use ristretto_classfile::{
    ClassAccessFlags as Class, ClassFile, ConstantPool, JAVA_8, Method, MethodAccessFlags as Flags,
    Result,
    attributes::{Attribute, Instruction::*},
};

fn service_class() -> Result<Vec<u8>> {
    let mut pool = ConstantPool::default();
    let this_class = pool.add_class("com/corbetq/dockpilot/MonitorService")?;
    let super_class = pool.add_class("android/app/Service")?;
    let system = pool.add_class("java/lang/System")?;
    let library = pool.add_string("dockpilot")?;
    let load = pool.add_method_ref(system, "loadLibrary", "(Ljava/lang/String;)V")?;
    let init = pool.add_method_ref(super_class, "<init>", "()V")?;
    let stopped = pool.add_method_ref(this_class, "stopped", "()V")?;
    let destroy = pool.add_method_ref(super_class, "onDestroy", "()V")?;
    let code_name = pool.add_utf8("Code")?;

    let mut methods = Vec::new();
    for (flags, name, descriptor, locals, code) in [
        // Load JNI exports even if Android creates a fresh service instance.
        (
            Flags::STATIC,
            "<clinit>",
            "()V",
            0,
            vec![Ldc_w(library), Invokestatic(load), Return],
        ),
        (
            Flags::PUBLIC,
            "<init>",
            "()V",
            1,
            vec![Aload_0, Invokespecial(init), Return],
        ),
        // This is a started service. It never accepts Binder clients.
        (
            Flags::PUBLIC,
            "onBind",
            "(Landroid/content/Intent;)Landroid/os/IBinder;",
            2,
            vec![Aconst_null, Areturn],
        ),
        (
            Flags::PUBLIC | Flags::NATIVE,
            "onStartCommand",
            "(Landroid/content/Intent;II)I",
            0,
            vec![],
        ),
        (Flags::PRIVATE | Flags::NATIVE, "stopped", "()V", 0, vec![]),
        // Notify the Rust worker before invoking Service.onDestroy().
        (
            Flags::PUBLIC,
            "onDestroy",
            "()V",
            1,
            vec![
                Aload_0,
                Invokespecial(stopped),
                Aload_0,
                Invokespecial(destroy),
                Return,
            ],
        ),
    ] {
        let attributes = if flags.contains(Flags::NATIVE) {
            Vec::new()
        } else {
            vec![Attribute::Code {
                name_index: code_name,
                // Each call consumes a single reference and returns void.
                max_stack: 1,
                max_locals: locals,
                code,
                exception_table: Vec::new(),
                attributes: Vec::new(),
            }]
        };
        methods.push(Method {
            access_flags: flags,
            name_index: pool.add_utf8(name)?,
            descriptor_index: pool.add_utf8(descriptor)?,
            attributes,
        });
    }

    let class = ClassFile {
        version: JAVA_8,
        access_flags: Class::PUBLIC | Class::FINAL | Class::SUPER,
        constant_pool: pool,
        this_class,
        super_class,
        methods,
        ..Default::default()
    };
    class.verify()?;
    let mut bytes = Vec::new();
    class.to_bytes(&mut bytes)?;
    Ok(bytes)
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args_os()
        .nth(1)
        .ok_or("Fichier .class de destination manquant.")?;
    std::fs::write(output, service_class()?)?;
    Ok(())
}

#[test]
fn service_matches_android_and_jni_signatures() -> Result<()> {
    let class = ClassFile::from_bytes(&service_class()?)?;
    class.verify()?;
    let pool = &class.constant_pool;
    assert_eq!(class.class_name()?, "com/corbetq/dockpilot/MonitorService");
    assert_eq!(
        pool.try_get_class(class.super_class)?,
        "android/app/Service"
    );
    let mut natives = Vec::new();
    for method in class.methods {
        let native = method.access_flags.contains(Flags::NATIVE);
        assert_eq!(native, method.attributes.is_empty());
        if native {
            natives.push((
                pool.try_get_utf8(method.name_index)?.to_string(),
                pool.try_get_utf8(method.descriptor_index)?.to_string(),
            ));
        }
    }
    assert_eq!(
        natives,
        [
            (
                "onStartCommand".to_owned(),
                "(Landroid/content/Intent;II)I".to_owned()
            ),
            ("stopped".to_owned(), "()V".to_owned()),
        ]
    );
    Ok(())
}
