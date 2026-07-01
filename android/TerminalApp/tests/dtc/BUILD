load("//wireless/android/pixel/testtools/ml_test_agent/task_to_script/test_meta_runner/builddefs:gen_test.bzl", "generate_all_test_targets")

generate_all_test_targets(
    name = "tc001_initial_install_wifi",
    include_list = [":preconditions"],
    src_list = ["tc001_initial_install_wifi"],
)

generate_all_test_targets(
    name = "tc002_install_blocked_mobile_data",
    include_list = [":preconditions"],
    src_list = ["tc002_install_blocked_mobile_data"],
)

generate_all_test_targets(
    name = "tc003_resume_install_mobile_data",
    include_list = [":preconditions"],
    src_list = ["tc003_resume_install_mobile_data"],
)

generate_all_test_targets(
    name = "tc004_custom_image_install",
    custom_files = {
        "images.tar.gz": ["images.tar.gz"],
    },
    include_list = [":preconditions"],
    src_list = ["tc004_custom_image_install"],
)

generate_all_test_targets(
    name = "tc001a_system_settings_toggle",
    include_list = [":preconditions"],
    src_list = ["tc001a_system_settings_toggle"],
)

generate_all_test_targets(
    name = "tc001c_toggle_deactivation_reset",
    custom_files = {
        "images.tar.gz": ["images.tar.gz"],
    },
    include_list = [":preconditions"],
    src_list = ["tc001c_toggle_deactivation_reset"],
)

filegroup(
    name = "preconditions",
    srcs = ["preconditions.yaml"],
    visibility = ["//visibility:public"],
)
