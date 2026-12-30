cmake_minimum_required(VERSION 3.16)
project(rbaloo-search LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
# Avoid copy relocations so binaries built on one distro (e.g. Ubuntu CI) load
# against newer Qt6 libraries with protected data symbols (e.g. Arch/Manjaro).
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

find_package(Qt6 REQUIRED COMPONENTS Widgets)

add_executable(rbaloo-search main.cpp)
target_link_libraries(rbaloo-search PRIVATE Qt6::Widgets)
target_link_options(rbaloo-search PRIVATE "-Wl,-z,nocopyreloc")
install(TARGETS rbaloo-search RUNTIME DESTINATION bin)
